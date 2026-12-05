//! Native MCP sign-in lifecycle. The protocol lives in wisp-mcp; this host
//! owns attempt identity, config races, cancellation and the existing keyring.
use crate::{
    mcp::{McpServer, McpTransport},
    Server,
};
use anyhow::{bail, ensure, Context, Result};
use std::collections::HashMap;
use tokio::{net::TcpListener, sync::oneshot};
use wisp_dto::native_mcp::McpOAuthStart;
use wisp_mcp::oauth::{self, Credential, PendingAuthorization};

struct Prepared {
    listener: TcpListener,
    pending: PendingAuthorization,
    cancelled: oneshot::Receiver<()>,
    server: McpServer,
}

struct Attempt {
    id: String,
    cancel: oneshot::Sender<()>,
    prepared: Option<Prepared>,
}

#[derive(Default)]
pub(crate) struct State {
    attempts: HashMap<String, Attempt>,
}

impl State {
    pub fn cancel_all(&mut self) {
        for (_, attempt) in self.attempts.drain() {
            let _ = attempt.cancel.send(());
        }
    }
    pub fn cancel(&mut self, server: &str) {
        if let Some(attempt) = self.attempts.remove(server) {
            let _ = attempt.cancel.send(());
        }
    }
    fn current(&self, server: &str, id: &str) -> bool {
        self.attempts
            .get(server)
            .is_some_and(|attempt| attempt.id == id)
    }
}

fn resource(server: &McpServer) -> Result<&str> {
    ensure!(
        server.oauth,
        "Choose OAuth for this MCP server before signing in"
    );
    match &server.transport {
        McpTransport::Http { url } => Ok(url.trim()),
        _ => bail!("OAuth is available only for HTTP MCP servers"),
    }
}

impl Server {
    async fn oauth_server(&self, id: &str) -> Result<McpServer> {
        crate::mcp::load(&self.0.store)
            .await
            .into_iter()
            .find(|server| server.id == id)
            .context("That MCP server is no longer saved")
    }

    pub(crate) async fn mcp_oauth_secret(&self, id: &str) -> Result<String> {
        Ok(format!("desktop.mcp.{}.{}.oauth", self.key_id().await?, id))
    }

    pub(crate) async fn mcp_oauth_ready(&self, server: &McpServer) -> bool {
        let Ok(resource) = resource(server) else {
            return false;
        };
        let Ok(key) = self.mcp_oauth_secret(&server.id).await else {
            return false;
        };
        self.0
            .secrets
            .get(&key)
            .and_then(|raw| serde_json::from_str::<Credential>(&raw).ok())
            .is_some_and(|credential| credential.is_for_resource(resource))
    }

    async fn oauth_route(&self, server: &McpServer) -> String {
        if server.proxy.trim().is_empty() {
            crate::network::load(&self.0.store).await.mcp_proxy_url
        } else {
            server.proxy.clone()
        }
    }

    /// Discovery binds a loopback listener before the native UI opens the
    /// system browser. An attempt id prevents stale replies from winning.
    pub async fn begin_mcp_oauth(&self, id: &str, attempt_id: &str) -> Result<McpOAuthStart> {
        let attempt_id = uuid::Uuid::parse_str(attempt_id)
            .context("Invalid MCP sign-in attempt")?
            .to_string();
        let (server, attempt_id, cancelled) = {
            let mut state = self.0.mcp_oauth.lock().await;
            ensure!(
                !self
                    .0
                    .shutting_down
                    .load(std::sync::atomic::Ordering::Relaxed),
                "Wisp is shutting down"
            );
            let server = self.oauth_server(id).await?;
            resource(&server)?;
            state.cancel(id);
            let (cancel, cancelled) = oneshot::channel();
            state.attempts.insert(
                id.into(),
                Attempt {
                    id: attempt_id.clone(),
                    cancel,
                    prepared: None,
                },
            );
            (server, attempt_id, cancelled)
        };
        let owner = std::sync::Arc::downgrade(&self.0);
        let expiring_server = id.to_owned();
        let expiring_attempt = attempt_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(10 * 60)).await;
            if let Some(owner) = owner.upgrade() {
                let mut state = owner.mcp_oauth.lock().await;
                if state.current(&expiring_server, &expiring_attempt) {
                    state.cancel(&expiring_server);
                }
            }
        });
        let route = self.oauth_route(&server).await;
        let discovery = tokio::select! {
            biased;
            _ = cancelled => Err(anyhow::anyhow!("MCP sign-in was cancelled")),
            result = oauth::begin_authorization(resource(&server)?, &route) => result,
        };
        let mut state = self.0.mcp_oauth.lock().await;
        ensure!(
            state.current(id, &attempt_id),
            "MCP sign-in was cancelled or replaced"
        );
        let (listener, pending) = match discovery {
            Ok(prepared) => prepared,
            Err(error) => {
                state.cancel(id);
                return Err(error);
            }
        };
        let authorization_url = pending.authorization_url().to_owned();
        let (cancel, cancelled) = oneshot::channel();
        state.attempts.insert(
            id.into(),
            Attempt {
                id: attempt_id.clone(),
                cancel,
                prepared: Some(Prepared {
                    listener,
                    pending,
                    cancelled,
                    server,
                }),
            },
        );
        Ok(McpOAuthStart {
            attempt_id,
            authorization_url,
        })
    }

    pub async fn finish_mcp_oauth(&self, id: &str, attempt_id: &str) -> Result<()> {
        let prepared = {
            let mut state = self.0.mcp_oauth.lock().await;
            ensure!(
                state.current(id, attempt_id),
                "MCP sign-in was cancelled or replaced"
            );
            state
                .attempts
                .get_mut(id)
                .unwrap()
                .prepared
                .take()
                .context("MCP sign-in is already being completed")?
        };
        let result = tokio::select! {
            biased;
            _ = prepared.cancelled => Err(anyhow::anyhow!("MCP sign-in was cancelled")),
            result = oauth::finish_authorization(prepared.listener, prepared.pending) => result,
        };
        let _access = self.0.mcp_access.write().await;
        let mut state = self.0.mcp_oauth.lock().await;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Wisp is shutting down"
        );
        ensure!(
            state.current(id, attempt_id),
            "MCP sign-in was cancelled or replaced"
        );
        state.attempts.remove(id);
        let credential = result?;
        let current = self.oauth_server(id).await?;
        ensure!(
            current == prepared.server && credential.is_for_resource(resource(&current)?),
            "MCP configuration changed during sign-in; sign in again"
        );
        let key = self.mcp_oauth_secret(id).await?;
        self.0
            .secrets
            .set(&key, &serde_json::to_string(&credential)?)?;
        self.0.mcp.close(id).await;
        Ok(())
    }

    pub async fn cancel_mcp_oauth(&self, id: &str, attempt_id: &str) {
        let mut state = self.0.mcp_oauth.lock().await;
        if state.current(id, attempt_id) {
            state.cancel(id);
        }
    }

    pub async fn forget_mcp_oauth(&self, id: &str) -> Result<()> {
        let _access = self.0.mcp_access.write().await;
        let mut state = self.0.mcp_oauth.lock().await;
        self.oauth_server(id).await?;
        state.cancel(id);
        self.0.secrets.set(&self.mcp_oauth_secret(id).await?, "")?;
        self.0.mcp.close(id).await;
        Ok(())
    }

    /// Serialize refresh rotation with edits, sign-out and callback persistence.
    /// A configured OAuth server fails closed if its credential is unavailable.
    pub(crate) async fn mcp_oauth_token(&self, server: &McpServer) -> Result<String> {
        let _state = self.0.mcp_oauth.lock().await;
        let current = self.oauth_server(&server.id).await?;
        ensure!(
            current == *server,
            "MCP configuration changed; try connecting again"
        );
        let resource = resource(server)?;
        let key = self.mcp_oauth_secret(&server.id).await?;
        let raw = self
            .0
            .secrets
            .get(&key)
            .filter(|raw| !raw.is_empty())
            .context("Sign in to this MCP server first")?;
        let mut credential: Credential =
            serde_json::from_str(&raw).context("Saved MCP sign-in is invalid; sign in again")?;
        ensure!(
            credential.is_for_resource(resource),
            "MCP server address changed; sign in again"
        );
        if credential.expires_soon() {
            oauth::refresh(&mut credential, &self.oauth_route(server).await).await?;
            self.0
                .secrets
                .set(&key, &serde_json::to_string(&credential)?)?;
        }
        Ok(credential.access_token().into())
    }
}
