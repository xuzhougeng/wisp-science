use super::*;
use crate::desktop::SecretStore;
#[path = "../../wisp-mcp/tests/support/oauth_server.rs"]
mod oauth_server;
use oauth_server::{callback, Fixture};

#[tokio::test]
async fn native_mcp_oauth_import_preserves_configuration_and_migrates_only_keyring_credentials() {
    let fixture = Fixture::start().await;
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("webview").join("wisp.sqlite");
    let webview = wisp_store::Store::open_application(&database)
        .await
        .unwrap();
    let entries: Vec<_> = ["signed-in", "missing", "invalid", "wrong-resource"]
        .into_iter()
        .map(|id| {
            json!({
                "id":id,"name":id,"enabled":true,"proxy_url":"none",
                "transport":{"kind":"http","url":fixture.resource(),"auth":"oauth",
                "headers":[{"name":"Authorization","value":"stale-bearer"}]}
            })
        })
        .collect();
    webview
        .set_setting("mcp_connections", &json!(entries).to_string())
        .await
        .unwrap();
    drop(webview);
    settle_webview_database(&database).await;
    let before = std::fs::read(&database).unwrap();
    let secrets = Arc::new(desktop::MemorySecrets::default());
    let mut legacy = json!({"client_id":"offline-client","token_endpoint":format!("{}/token", fixture.peer.root),
        "access_token":"old-imported-access", "refresh_token":"old-imported-refresh", "expires_at":0});
    secrets
        .set("mcp_oauth:signed-in", &legacy.to_string())
        .unwrap();
    secrets
        .set("mcp_oauth:invalid", "{unreadable-secret")
        .unwrap();
    legacy["resource"] = json!("https://different.example/mcp");
    secrets
        .set("mcp_oauth:wrong-resource", &legacy.to_string())
        .unwrap();
    let server = Server::open_with(
        config(temp.path()),
        models(Arc::default(), false),
        secrets.clone(),
    )
    .await
    .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    let planned = preview
        .groups
        .iter()
        .find(|group| group.group == "mcp_servers")
        .unwrap();
    assert_eq!(
        planned.items,
        ["signed-in", "missing", "invalid", "wrong-resource"]
    );
    assert_eq!(
        planned.without_secret,
        ["missing", "invalid", "wrong-resource"]
    );
    assert!(planned.held.is_empty());
    let imported = server
        .import_webview(&database, &[], &["mcp_servers".into()], &[])
        .await
        .unwrap();
    assert_eq!(imported.groups[0].without_secret, planned.without_secret);
    let rows = server.mcp_servers().await.unwrap();
    assert!(rows
        .iter()
        .all(|row| row.server.oauth && row.server.headers.is_empty() && !row.has_token));
    assert!(rows[0].oauth_ready && rows[1..].iter().all(|row| !row.oauth_ready));
    for row in &rows[1..] {
        assert!(server
            .test_mcp_server(&row.server.id)
            .await
            .unwrap_err()
            .to_string()
            .contains("Sign in"));
    }
    let key = server.mcp_oauth_secret("signed-in").await.unwrap();
    let stored = secrets.get(&key).unwrap();
    assert!(stored.contains("old-imported-access") && stored.contains(&fixture.resource()));
    // The imported refresh token uses the same protocol service as new sign-ins.
    assert_eq!(
        server.test_mcp_server("signed-in").await.unwrap(),
        [rows[0].server.tool_name("fixture_read")]
    );
    assert!(secrets.get(&key).unwrap().contains("offline-refresh-2"));
    assert_eq!(
        fixture.peer.tokens.lock().unwrap()[0]["resource"],
        fixture.resource()
    );
    let stored = server
        .0
        .store
        .get_setting("desktop.mcp_servers")
        .await
        .unwrap()
        .unwrap();
    for secret in [
        "old-imported-access",
        "old-imported-refresh",
        "stale-bearer",
        "offline-refresh-2",
    ] {
        assert!(!stored.contains(secret));
    }
    assert_eq!(std::fs::read(&database).unwrap(), before);
    assert!(secrets
        .get("mcp_oauth:signed-in")
        .unwrap()
        .contains("old-imported-refresh"));
    assert!(server
        .import_webview(&database, &[], &["mcp_servers".into()], &[])
        .await
        .unwrap()
        .groups
        .is_empty());
    server.shutdown().await;
}

async fn complete(server: &Server, id: &str, start: wisp_dto::native_mcp::McpOAuthStart) {
    let host = server.clone();
    let id = id.to_owned();
    let finished = tokio::spawn(async move { host.finish_mcp_oauth(&id, &start.attempt_id).await });
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(callback(&start.authorization_url, None))
        .send()
        .await
        .unwrap();
    finished.await.unwrap().unwrap();
}

#[tokio::test]
async fn native_mcp_oauth_keeps_credentials_in_the_keyring_and_invalidates_stale_attempts() {
    let fixture = Fixture::start().await;
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let input = |id: Option<String>, url: String| desktop::McpServerInput {
        id,
        name: "Offline MCP".into(),
        transport: desktop::McpTransport::Http { url },
        oauth: Some(true),
        token: Some("previous-bearer".into()),
        env: None,
        headers: Some(vec![("Authorization".into(), "previous-header".into())]),
        proxy: Some("none".into()),
    };
    let saved = server
        .save_mcp_server(input(None, fixture.resource()))
        .await
        .unwrap();
    let id = &saved.id;
    assert!(saved.headers.is_empty());
    assert!(!server.mcp_servers().await.unwrap()[0].oauth_ready);
    assert!(server
        .test_mcp_server(id)
        .await
        .unwrap_err()
        .to_string()
        .contains("Sign in"));
    let start = server
        .begin_mcp_oauth(id, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    complete(&server, id, start).await;
    let key = server.mcp_oauth_secret(id).await.unwrap();
    assert!(server
        .0
        .secrets
        .get(&key)
        .unwrap()
        .contains("offline-access-1"));
    let rows = server.mcp_servers().await.unwrap();
    assert!(rows[0].oauth_ready && !rows[0].has_token);
    let settings = server
        .0
        .store
        .get_setting("desktop.mcp_servers")
        .await
        .unwrap()
        .unwrap();
    assert!(!settings.contains("offline-access") && !settings.contains("offline-refresh"));

    // Expiry triggers one refresh with rotation before the MCP handshake.
    assert_eq!(
        server.test_mcp_server(id).await.unwrap(),
        [saved.tool_name("fixture_read")]
    );
    assert!(server
        .0
        .secrets
        .get(&key)
        .unwrap()
        .contains("offline-refresh-2"));
    assert_eq!(fixture.peer.tokens.lock().unwrap().len(), 2);
    let mut expired: serde_json::Value =
        serde_json::from_str(&server.0.secrets.get(&key).unwrap()).unwrap();
    expired["expires_at"] = json!(0);
    server.0.secrets.set(&key, &expired.to_string()).unwrap();
    fixture.peer.fail_refresh.store(true, Ordering::Relaxed);
    let error = server.test_mcp_server(id).await.unwrap_err().to_string();
    assert!(error.contains("refresh"));
    assert!(!error.contains("secret-that-must-not-be-shown"));
    assert!(
        server.mcp_tools().await.is_empty(),
        "failed refresh must not reuse a cached authorized connection"
    );
    server.forget_mcp_oauth(id).await.unwrap();
    assert!(!server.mcp_servers().await.unwrap()[0].oauth_ready);
    assert_eq!(server.0.secrets.get(&key).as_deref(), Some(""));

    // A new attempt replaces the old listener; a late cancel for the old id
    // cannot cancel the new browser flow.
    fixture.peer.fail_refresh.store(false, Ordering::Relaxed);
    let old = server
        .begin_mcp_oauth(id, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    let new = server
        .begin_mcp_oauth(id, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    server.cancel_mcp_oauth(id, &old.attempt_id).await;
    assert!(server.finish_mcp_oauth(id, &old.attempt_id).await.is_err());
    complete(&server, id, new).await;

    // Changing the resource cancels a pending callback and clears the old
    // resource's credential; a late callback must not put it back.
    let pending = server
        .begin_mcp_oauth(id, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    server
        .save_mcp_server(input(
            Some(id.clone()),
            format!("{}?changed=1", fixture.resource()),
        ))
        .await
        .unwrap();
    assert!(server
        .finish_mcp_oauth(id, &pending.attempt_id)
        .await
        .is_err());
    assert_eq!(server.0.secrets.get(&key).as_deref(), Some(""));
    assert!(!server.mcp_servers().await.unwrap()[0].oauth_ready);
    server
        .save_mcp_server(input(Some(id.clone()), fixture.resource()))
        .await
        .unwrap();
    let pending = server
        .begin_mcp_oauth(id, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    server.delete_mcp_server(id).await.unwrap();
    assert!(server
        .finish_mcp_oauth(id, &pending.attempt_id)
        .await
        .is_err());
    assert!(server.mcp_servers().await.unwrap().is_empty());
    assert_eq!(server.0.secrets.get(&key).as_deref(), Some(""));
    let saved = server
        .save_mcp_server(input(None, fixture.resource()))
        .await
        .unwrap();
    let pending = server
        .begin_mcp_oauth(&saved.id, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    let address = url::Url::parse(&callback(&pending.authorization_url, None)).unwrap();
    server.shutdown().await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", address.port().unwrap()))
            .await
            .is_err()
    );
    assert!(server
        .begin_mcp_oauth(&saved.id, &uuid::Uuid::new_v4().to_string())
        .await
        .is_err());
}
