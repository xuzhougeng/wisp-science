//! OAuth support for remote MCP servers.
//!
//! OAuth 2.0 authorization-code flow with PKCE, protected-resource metadata,
//! and dynamic client registration are handled without exposing credentials
//! to the UI. Hosts own cancellation and persistence in their existing keyring;
//! this shared module has no window or storage dependency.
//! Protocol reference: https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization

use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::Utc;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::Instant,
};
use url::Url;

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

const CALLBACK_PATH: &str = "/callback";
const AUTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const CALLBACK_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone)]
pub struct PendingAuthorization {
    authorization_url: String,
    state: String,
    code_verifier: String,
    redirect_uri: String,
    client_id: String,
    client_secret: Option<String>,
    token_endpoint: String,
    resource: String,
    /// The connection's network route, reused for the code exchange.
    proxy: String,
}

impl PendingAuthorization {
    pub fn authorization_url(&self) -> &str {
        &self.authorization_url
    }
}

#[derive(Deserialize)]
struct ProtectedResourceMetadata {
    resource: String,
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Deserialize)]
struct AuthorizationServerMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
}

#[derive(Deserialize)]
struct ClientRegistration {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Credential {
    // Older host credentials are accepted only after their caller explicitly
    // binds them to the original resource; never infer it from a changed URL.
    #[serde(default)]
    resource: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    token_endpoint: String,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<i64>,
}

#[derive(Deserialize)]
struct TokenResponse {
    token_type: String,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

/// `proxy` is the connection's resolved route (`network::mcp_proxy_for`).
fn http_client(proxy: &str) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder();
    // Never forward a code, refresh token or client secret through a redirect.
    let builder = builder.redirect(reqwest::redirect::Policy::none());
    let builder = match proxy.trim() {
        "" => builder,
        "none" => builder.no_proxy(),
        proxy => builder.proxy(reqwest::Proxy::all(proxy)?),
    };
    builder
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("build MCP OAuth HTTP client")
}

fn random_urlsafe(bytes: usize) -> Result<String> {
    let mut value = vec![0_u8; bytes];
    SystemRandom::new()
        .fill(&mut value)
        .map_err(|_| anyhow!("generate secure random OAuth value"))?;
    Ok(URL_SAFE_NO_PAD.encode(value))
}

fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn callback_url(listener: &TcpListener) -> Result<String> {
    let address = listener
        .local_addr()
        .context("read MCP OAuth callback address")?;
    Ok(format!(
        "http://127.0.0.1:{}{CALLBACK_PATH}",
        address.port()
    ))
}

/// RFC 9728 places protected-resource metadata before the resource path. For
/// `https://mcp.notion.com/mcp`, the discovery URL is therefore
/// `https://mcp.notion.com/.well-known/oauth-protected-resource/mcp`.
fn protected_resource_metadata_url(resource: &str) -> Result<Url> {
    let resource = Url::parse(resource).context("parse MCP resource URL")?;
    let resource_path = resource.path().trim_end_matches('/');
    let mut metadata = resource.clone();
    metadata.set_path(&format!(
        "/.well-known/oauth-protected-resource{resource_path}"
    ));
    metadata.set_query(None);
    metadata.set_fragment(None);
    Ok(metadata)
}

/// RFC 8414 inserts the well-known suffix before an issuer path.
fn authorization_server_metadata_url(issuer: &str) -> Result<Url> {
    let issuer = Url::parse(issuer).context("parse MCP authorization server URL")?;
    let issuer_path = issuer.path().trim_end_matches('/');
    let mut metadata = issuer.clone();
    metadata.set_path(&format!(
        "/.well-known/oauth-authorization-server{issuer_path}"
    ));
    metadata.set_query(None);
    metadata.set_fragment(None);
    Ok(metadata)
}

/// OpenID Connect discovery appends its suffix to the issuer path.
fn openid_configuration_url(issuer: &str) -> Result<Url> {
    let issuer = Url::parse(issuer).context("parse MCP authorization server URL")?;
    let issuer_path = issuer.path().trim_end_matches('/');
    let mut metadata = issuer.clone();
    metadata.set_path(&format!("{issuer_path}/.well-known/openid-configuration"));
    metadata.set_query(None);
    metadata.set_fragment(None);
    Ok(metadata)
}

async fn json_response<T: serde::de::DeserializeOwned>(
    mut response: reqwest::Response,
    operation: &str,
) -> Result<T> {
    let status = response.status();
    if !status.is_success() {
        // Error bodies may echo credentials. Never return them to a window or log.
        return Err(anyhow!("{operation} failed with {status}"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.context("read MCP OAuth response")? {
        anyhow::ensure!(
            bytes.len().saturating_add(chunk.len()) <= MAX_RESPONSE_BYTES,
            "MCP OAuth response is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    // Serde's type errors can quote a response value, including a credential.
    // Keep diagnostics useful without preserving that error as a source.
    serde_json::from_slice(&bytes).map_err(|error| {
        anyhow!(
            "Invalid {operation} response at line {}, column {}",
            error.line(),
            error.column()
        )
    })
}

/// Local loopback HTTP is supported for development services and offline
/// fixtures. Remote authorization endpoints always require TLS.
fn endpoint(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("invalid MCP OAuth URL")?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        _ => false,
    };
    anyhow::ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback),
        "MCP OAuth requires HTTPS (HTTP is allowed only on loopback)"
    );
    anyhow::ensure!(
        url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "MCP OAuth URL must have a host and no embedded credentials or fragment"
    );
    Ok(url)
}

fn same_resource(left: &str, right: &str) -> bool {
    match (endpoint(left), endpoint(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn token_expiry(tokens: &TokenResponse) -> Result<Option<i64>> {
    anyhow::ensure!(
        tokens.token_type.eq_ignore_ascii_case("Bearer"),
        "MCP OAuth token type must be Bearer"
    );
    anyhow::ensure!(
        !tokens.access_token.is_empty()
            && !tokens
                .access_token
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control()),
        "MCP OAuth returned an invalid access token"
    );
    tokens
        .expires_in
        .map(|seconds| {
            anyhow::ensure!(seconds > 0, "MCP OAuth returned an expired token");
            Utc::now()
                .timestamp()
                .checked_add(seconds)
                .context("MCP OAuth expiry is out of range")
        })
        .transpose()
}

fn challenge(headers: &reqwest::header::HeaderMap) -> (Option<String>, Option<String>) {
    let bearer = regex::Regex::new(r"(?i)(?:^|,\s*)Bearer\s+(.+)").unwrap();
    let parameter = regex::Regex::new(
        r#"(?i)(?:^|[,\s])(resource_metadata|scope)\s*=\s*(?:"([^"]*)"|([^,\s]+))"#,
    )
    .unwrap();
    for header in headers.get_all(reqwest::header::WWW_AUTHENTICATE) {
        let Some(raw) = header.to_str().ok().and_then(|raw| bearer.captures(raw)) else {
            continue;
        };
        let mut resource = None;
        let mut scope = None;
        for captured in parameter.captures_iter(&raw[1]) {
            let value = captured
                .get(2)
                .or_else(|| captured.get(3))
                .unwrap()
                .as_str()
                .to_owned();
            match captured[1].to_ascii_lowercase().as_str() {
                "resource_metadata" => resource = Some(value),
                "scope" => scope = Some(value),
                _ => {}
            }
        }
        if resource.is_some() || scope.is_some() {
            return (resource, scope);
        }
    }
    (None, None)
}

async fn discover_resource(
    client: &reqwest::Client,
    resource: &str,
) -> Result<(ProtectedResourceMetadata, Option<String>)> {
    let response = client
        .get(resource)
        .send()
        .await
        .context("probe MCP authorization requirements")?;
    let (metadata, scope) = challenge(response.headers());
    drop(response);
    let candidates = match metadata {
        Some(metadata) => vec![endpoint(&metadata)?],
        None => {
            let specific = protected_resource_metadata_url(resource)?;
            let mut root = specific.clone();
            root.set_path("/.well-known/oauth-protected-resource");
            if root == specific {
                vec![specific]
            } else {
                vec![specific, root]
            }
        }
    };
    let mut last = None;
    for url in candidates {
        let result = async {
            json_response(
                client
                    .get(url)
                    .send()
                    .await
                    .context("discover MCP protected resource")?,
                "MCP OAuth discovery",
            )
            .await
        }
        .await;
        match result {
            Ok(metadata) => return Ok((metadata, scope)),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("MCP protected resource metadata is unavailable")))
}

async fn discover_authorization_server(
    client: &reqwest::Client,
    issuer: &str,
) -> Result<AuthorizationServerMetadata> {
    let issuer_url = endpoint(issuer)?;
    anyhow::ensure!(
        issuer_url.query().is_none(),
        "OAuth issuer must not contain a query"
    );
    let mut openid_inserted = authorization_server_metadata_url(issuer)?;
    openid_inserted.set_path(
        &openid_inserted
            .path()
            .replace("oauth-authorization-server", "openid-configuration"),
    );
    let urls = [
        authorization_server_metadata_url(issuer)?,
        openid_inserted,
        openid_configuration_url(issuer)?,
    ];
    let mut errors = Vec::new();
    for url in urls {
        let result = async {
            let response = client
                .get(url.clone())
                .send()
                .await
                .with_context(|| format!("request {url}"))?;
            json_response(response, "MCP authorization-server discovery").await
        }
        .await;
        match result {
            Ok(metadata) => {
                let metadata: AuthorizationServerMetadata = metadata;
                anyhow::ensure!(
                    endpoint(&metadata.issuer)? == issuer_url,
                    "MCP OAuth issuer did not match discovery"
                );
                anyhow::ensure!(
                    metadata
                        .code_challenge_methods_supported
                        .iter()
                        .any(|method| method == "S256"),
                    "MCP OAuth server does not advertise PKCE S256"
                );
                endpoint(&metadata.authorization_endpoint)?;
                endpoint(&metadata.token_endpoint)?;
                if let Some(registration) = &metadata.registration_endpoint {
                    endpoint(registration)?;
                }
                return Ok(metadata);
            }
            Err(error) => errors.push(format!("{url}: {error:#}")),
        }
    }
    Err(anyhow!(
        "MCP authorization-server discovery failed: {}",
        errors.join("; ")
    ))
}

/// Bind the loopback callback listener before registering a dynamic client, so
/// the exact redirect URI is known before the user opens a browser.
pub async fn begin_authorization(
    resource_url: &str,
    proxy: &str,
) -> Result<(TcpListener, PendingAuthorization)> {
    let resource = endpoint(resource_url)?.to_string();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind local MCP OAuth callback")?;
    let redirect_uri = callback_url(&listener)?;
    let client = http_client(proxy)?;

    let (protected, challenged_scope) = discover_resource(&client, &resource).await?;
    anyhow::ensure!(
        same_resource(&protected.resource, &resource),
        "MCP OAuth resource did not match the configured server"
    );
    let auth_server = protected
        .authorization_servers
        .first()
        .ok_or_else(|| anyhow!("MCP OAuth discovery returned no authorization server"))?;
    let metadata = discover_authorization_server(&client, auth_server).await?;
    let registration_endpoint = metadata
        .registration_endpoint
        .as_deref()
        .ok_or_else(|| anyhow!("MCP OAuth server does not support dynamic client registration"))?;
    let registration: ClientRegistration = json_response(
        client
            .post(registration_endpoint)
            .header("accept", "application/json")
            .json(&json!({
                "client_name": "Wisp Science",
                "client_uri": "https://github.com/xuzhougeng/wisp-science",
                "redirect_uris": [redirect_uri],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none"
            }))
            .send()
            .await
            .context("register Wisp with MCP OAuth server")?,
        "MCP dynamic client registration",
    )
    .await?;

    let code_verifier = random_urlsafe(32)?;
    let state = random_urlsafe(32)?;
    let requested_scopes = challenged_scope.unwrap_or_else(|| protected.scopes_supported.join(" "));
    let mut authorization_url =
        Url::parse(&metadata.authorization_endpoint).context("parse MCP authorization endpoint")?;
    let mut query = authorization_url.query_pairs_mut();
    query
        .append_pair("response_type", "code")
        .append_pair("client_id", &registration.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &state)
        .append_pair("code_challenge", &code_challenge(&code_verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &resource)
        .append_pair("prompt", "consent");
    if !requested_scopes.is_empty() {
        query.append_pair("scope", &requested_scopes);
    }
    drop(query);
    Ok((
        listener,
        PendingAuthorization {
            authorization_url: authorization_url.into(),
            state,
            code_verifier,
            redirect_uri,
            client_id: registration.client_id,
            client_secret: registration.client_secret,
            token_endpoint: metadata.token_endpoint,
            resource,
            proxy: proxy.to_owned(),
        },
    ))
}

fn callback_request_url(request: &str) -> Result<Url> {
    let target = request
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|line| line.split_whitespace().next())
        .ok_or_else(|| anyhow!("invalid local OAuth callback request"))?;
    anyhow::ensure!(
        target.starts_with('/') && !target.starts_with("//"),
        "invalid local OAuth callback target"
    );
    let url = Url::parse(&format!("http://127.0.0.1{target}"))
        .context("parse local OAuth callback URL")?;
    if url.path() != CALLBACK_PATH {
        return Err(anyhow!("unexpected local OAuth callback path"));
    }
    Ok(url)
}

fn callback_parameters(request: &str) -> Result<(Option<String>, String, Option<String>)> {
    let url = callback_request_url(request)?;
    let mut params = std::collections::HashMap::new();
    for (name, value) in url.query_pairs() {
        anyhow::ensure!(
            !params.contains_key(&name),
            "MCP OAuth callback repeats a parameter"
        );
        params.insert(name, value);
    }
    let error = params.get("error").map(|s| s.to_string());
    let state = params
        .get("state")
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("OAuth callback is missing state"))?;
    let code = params.get("code").map(|s| s.to_string());
    Ok((code, state, error))
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn reply_callback(stream: &mut TcpStream, ok: bool, message: &str) {
    let title = if ok {
        "MCP authorization received"
    } else {
        "MCP connection failed"
    };
    let message = html_escape(message);
    let body = format!("<!doctype html><meta charset=\"utf-8\"><title>{title}</title><h1>{title}</h1><p>{message}</p><p>You can close this tab and return to Wisp.</p>");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn read_callback_request(stream: &mut TcpStream, deadline: Instant) -> Option<String> {
    let mut request = Vec::with_capacity(2048);
    let mut buffer = [0_u8; 2048];
    while request.len() < 16 * 1024 {
        let read_deadline = std::cmp::min(deadline, Instant::now() + CALLBACK_READ_TIMEOUT);
        let n = match tokio::time::timeout_at(read_deadline, stream.read(&mut buffer)).await {
            Ok(Ok(n)) => n,
            _ => return None,
        };
        if n == 0 {
            return None;
        }
        request.extend_from_slice(&buffer[..n]);
        if request.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let request = std::str::from_utf8(&request).ok()?.to_string();
    if !request.contains("\r\n\r\n") {
        return None;
    }
    callback_request_url(&request).is_ok().then_some(request)
}

async fn accept_callback_request(
    listener: &TcpListener,
    deadline: Instant,
) -> Result<(TcpStream, String)> {
    loop {
        let (mut stream, _) = tokio::time::timeout_at(deadline, listener.accept())
            .await
            .map_err(|_| anyhow!("MCP authorization timed out after 10 minutes"))?
            .context("accept MCP OAuth callback")?;
        if let Some(request) = read_callback_request(&mut stream, deadline).await {
            return Ok((stream, request));
        }
        let _ = stream.shutdown().await;
    }
}

async fn exchange_code(pending: &PendingAuthorization, code: &str) -> Result<Credential> {
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("client_id", pending.client_id.clone()),
        ("redirect_uri", pending.redirect_uri.clone()),
        ("code_verifier", pending.code_verifier.clone()),
        ("resource", pending.resource.clone()),
    ];
    if let Some(secret) = &pending.client_secret {
        form.push(("client_secret", secret.clone()));
    }
    let tokens: TokenResponse = json_response(
        http_client(&pending.proxy)?
            .post(&pending.token_endpoint)
            .header("accept", "application/json")
            .form(&form)
            .send()
            .await
            .context("exchange MCP authorization code")?,
        "MCP token exchange",
    )
    .await?;
    let expires_at = token_expiry(&tokens)?;
    Ok(Credential {
        resource: pending.resource.clone(),
        client_id: pending.client_id.clone(),
        client_secret: pending.client_secret.clone(),
        token_endpoint: pending.token_endpoint.clone(),
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at,
    })
}

/// Wait for a browser callback. Dropping this future cancels the flow and
/// closes the listener. The returned credential must be kept only in a keyring.
pub async fn finish_authorization(
    listener: TcpListener,
    pending: PendingAuthorization,
) -> Result<Credential> {
    let deadline = Instant::now() + AUTH_TIMEOUT;
    loop {
        let (mut stream, request) = accept_callback_request(&listener, deadline).await?;
        let (code, state, error) = match callback_parameters(&request) {
            Ok(parameters) => parameters,
            Err(_) => {
                reply_callback(&mut stream, false, "Invalid authorization callback.").await;
                continue;
            }
        };
        if state != pending.state {
            reply_callback(&mut stream, false, "Authorization state did not match.").await;
            continue;
        }
        if error.is_some() {
            reply_callback(&mut stream, false, "Authorization was declined.").await;
            return Err(anyhow!("MCP authorization was declined"));
        }
        let code = code
            .filter(|code| !code.is_empty())
            .ok_or_else(|| anyhow!("MCP OAuth callback is missing code"))?;
        let result = exchange_code(&pending, &code).await;
        reply_callback(
            &mut stream,
            result.is_ok(),
            if result.is_ok() {
                "Authorization completed. Return to Wisp to check the connection."
            } else {
                "Authorization could not be completed. See Wisp for details."
            },
        )
        .await;
        return result;
    }
}

impl Credential {
    /// Import the older desktop's keyring entry. The caller must supply the
    /// resource from the same saved connection, never from an edited form.
    /// Older entries did not record it; newer entries may not be rebound.
    /// This validates locally and performs no authorization or network access.
    pub fn from_legacy(raw: &str, original_resource: &str) -> Result<Self> {
        let mut credential: Self = serde_json::from_str(raw)
            .map_err(|_| anyhow!("Saved MCP sign-in is invalid; sign in again"))?;
        let resource = endpoint(original_resource)?;
        endpoint(&credential.token_endpoint)?;
        anyhow::ensure!(
            credential.resource.is_empty() || credential.is_for_resource(original_resource),
            "Saved MCP sign-in belongs to another resource"
        );
        let usable =
            |s: &str| !s.is_empty() && !s.chars().any(|ch| ch.is_whitespace() || ch.is_control());
        anyhow::ensure!(
            usable(&credential.client_id)
                && usable(&credential.access_token)
                && credential.refresh_token.as_deref().is_none_or(usable)
                && credential.client_secret.as_deref().is_none_or(usable),
            "Saved MCP sign-in is invalid; sign in again"
        );
        anyhow::ensure!(
            !credential.expires_soon() || credential.refresh_token.is_some(),
            "Saved MCP sign-in expired; sign in again"
        );
        credential.resource = resource.to_string();
        Ok(credential)
    }

    pub fn access_token(&self) -> &str {
        &self.access_token
    }
    pub fn expires_soon(&self) -> bool {
        self.expires_at
            .is_some_and(|expiry| expiry <= Utc::now().timestamp() + 60)
    }
    pub fn is_for_resource(&self, resource: &str) -> bool {
        same_resource(&self.resource, resource)
    }
}

pub async fn refresh(credential: &mut Credential, proxy: &str) -> Result<()> {
    endpoint(&credential.token_endpoint)?;
    endpoint(&credential.resource)?;
    let refresh_token = credential
        .refresh_token
        .clone()
        .ok_or_else(|| anyhow!("MCP access token expired; reconnect the service"))?;
    let mut form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token.clone()),
        ("client_id", credential.client_id.clone()),
        ("resource", credential.resource.clone()),
    ];
    if let Some(secret) = &credential.client_secret {
        form.push(("client_secret", secret.clone()));
    }
    let tokens: TokenResponse = json_response(
        http_client(proxy)?
            .post(&credential.token_endpoint)
            .header("accept", "application/json")
            .form(&form)
            .send()
            .await
            .context("refresh MCP access token")?,
        "MCP token refresh",
    )
    .await?;
    let expires_at = token_expiry(&tokens)?;
    credential.access_token = tokens.access_token;
    if let Some(rotated) = tokens.refresh_token {
        credential.refresh_token = Some(rotated);
    }
    credential.expires_at = expires_at;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_oauth_credentials_keep_the_original_resource_and_require_usable_secrets() {
        let resource = "https://resource.example/mcp";
        let original = json!({
            "client_id":"offline-client", "token_endpoint":"https://auth.example/token",
            "access_token":"offline-access", "refresh_token":"offline-refresh", "expires_at":0
        });
        let imported = Credential::from_legacy(&original.to_string(), resource).unwrap();
        assert!(imported.is_for_resource(resource));
        assert!(imported.expires_soon());
        assert!(!imported.is_for_resource("https://resource.example/other"));
        let serialized = serde_json::to_string(&imported).unwrap();
        assert!(Credential::from_legacy(&serialized, "https://different.example/mcp").is_err());
        assert!(Credential::from_legacy(&serialized, resource).is_ok());
        for (key, value) in [
            ("access_token", json!("")),
            ("access_token", json!("token\r\nheader")),
            ("access_token", json!("token\u{0}")),
            ("refresh_token", json!(null)),
            ("refresh_token", json!("")),
            ("client_id", json!("")),
            ("token_endpoint", json!("http://auth.example/token")),
        ] {
            let mut malformed = original.clone();
            malformed[key] = value;
            assert!(
                Credential::from_legacy(&malformed.to_string(), resource).is_err(),
                "{key}"
            );
        }
        let error = Credential::from_legacy("{broken-secret", resource)
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains("broken-secret"));
    }

    #[test]
    fn oauth_urls_callbacks_and_expiry_fail_closed() {
        for url in [
            "http://remote.example/token",
            "https://user:secret@example.com/token",
            "https://example.com/token#fragment",
            "file:///token",
        ] {
            assert!(endpoint(url).is_err());
        }
        assert!(endpoint("https://example.com/token").is_ok());
        assert!(endpoint("http://127.0.0.1:1234/token").is_ok());
        assert!(
            callback_parameters("GET /callback?state=a&state=b&code=c HTTP/1.1\r\n\r\n").is_err()
        );
        assert!(
            callback_parameters("GET @evil.example/callback?state=a HTTP/1.1\r\n\r\n").is_err()
        );
        for (token_type, expires_in) in [
            ("Basic", Some(1)),
            ("Bearer", Some(-1)),
            ("Bearer", Some(i64::MAX)),
        ] {
            assert!(token_expiry(&TokenResponse {
                access_token: "test".into(),
                token_type: token_type.into(),
                refresh_token: None,
                expires_in
            })
            .is_err());
        }
    }

    #[test]
    fn pkce_challenge_matches_rfc_7636_example() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn protected_resource_metadata_precedes_resource_path() {
        assert_eq!(
            protected_resource_metadata_url("https://mcp.notion.com/mcp")
                .unwrap()
                .as_str(),
            "https://mcp.notion.com/.well-known/oauth-protected-resource/mcp"
        );
    }

    #[test]
    fn authorization_server_metadata_preserves_issuer_path() {
        assert_eq!(
            authorization_server_metadata_url("https://login.example.com/tenant/oauth")
                .unwrap()
                .as_str(),
            "https://login.example.com/.well-known/oauth-authorization-server/tenant/oauth"
        );
        assert_eq!(
            openid_configuration_url("https://login.example.com/tenant/oauth")
                .unwrap()
                .as_str(),
            "https://login.example.com/tenant/oauth/.well-known/openid-configuration"
        );
    }

    #[test]
    fn callback_parser_decodes_code_and_state() {
        let (code, state, error) = callback_parameters(
            "GET /callback?code=abc%2B123&state=expected HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .unwrap();
        assert_eq!(code.as_deref(), Some("abc+123"));
        assert_eq!(state, "expected");
        assert!(error.is_none());
    }

    #[test]
    fn callback_parser_rejects_other_paths() {
        assert!(callback_parameters("GET /wrong?state=s HTTP/1.1\r\n\r\n").is_err());
    }

    #[test]
    fn callback_page_escapes_error_text() {
        assert_eq!(
            html_escape("<script>alert('x')</script>"),
            "&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"
        );
    }

    #[tokio::test]
    async fn callback_listener_skips_empty_preconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let preconnect = TcpStream::connect(address).await.unwrap();
        drop(preconnect);

        let sender = tokio::spawn(async move {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream
                .write_all(b"GET /callback?code=abc&state=s HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .await
                .unwrap();
        });
        let (_, request) = accept_callback_request(
            &listener,
            Instant::now() + std::time::Duration::from_secs(2),
        )
        .await
        .unwrap();
        sender.await.unwrap();
        assert!(request.starts_with("GET /callback?"));
    }
}
