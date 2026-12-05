#[path = "support/oauth_server.rs"]
mod oauth_server;
use base64::Engine;
use oauth_server::{callback, Fixture};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::atomic::Ordering};
use wisp_mcp::oauth;

#[tokio::test]
async fn oauth_discovery_callback_and_refresh_are_bound_to_the_resource() {
    let fixture = Fixture::start().await;
    let (listener, pending) = oauth::begin_authorization(&fixture.resource(), "none")
        .await
        .unwrap();
    let url = pending.authorization_url().to_owned();
    let parsed = url::Url::parse(&url).unwrap();
    let query: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(query["resource"], fixture.resource());
    assert_eq!(query["scope"], "files:read");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(
        fixture.peer.registrations.lock().unwrap()[0]["redirect_uris"][0],
        query["redirect_uri"]
    );
    let finish = tokio::spawn(oauth::finish_authorization(listener, pending));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    client
        .get(callback(&url, Some("wrong-state")))
        .send()
        .await
        .unwrap();
    assert!(
        !finish.is_finished(),
        "a foreign callback must not consume the real sign-in"
    );
    client.get(callback(&url, None)).send().await.unwrap();
    let mut credential = finish.await.unwrap().unwrap();
    assert!(credential.is_for_resource(&fixture.resource()));
    assert!(!credential.is_for_resource("https://another.example/mcp"));
    assert_eq!(credential.access_token(), "offline-access-1");
    assert!(credential.expires_soon());
    let requests = fixture.peer.tokens.lock().unwrap().clone();
    assert_eq!(requests[0]["resource"], fixture.resource());
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(requests[0]["code_verifier"].as_bytes())),
        query["code_challenge"]
    );
    oauth::refresh(&mut credential, "none").await.unwrap();
    assert_eq!(credential.access_token(), "offline-access-2");
    assert!(!credential.expires_soon());
    let requests = fixture.peer.tokens.lock().unwrap().clone();
    assert_eq!(requests[1]["resource"], fixture.resource());
    assert_eq!(requests[1]["refresh_token"], "offline-refresh-1");
    fixture.peer.fail_refresh.store(true, Ordering::Relaxed);
    let error = format!(
        "{:#}",
        oauth::refresh(&mut credential, "none").await.unwrap_err()
    );
    assert!(!error.contains("secret-that-must-not-be-shown"));
    assert_eq!(credential.access_token(), "offline-access-2");
    assert_eq!(
        fixture.peer.tokens.lock().unwrap()[2]["refresh_token"],
        "offline-refresh-2"
    );
    fixture.peer.fail_refresh.store(false, Ordering::Relaxed);
    fixture
        .peer
        .malformed_refresh
        .store(true, Ordering::Relaxed);
    let error = format!(
        "{:#}",
        oauth::refresh(&mut credential, "none").await.unwrap_err()
    );
    assert!(error.contains("Invalid MCP token refresh response"));
    assert!(!error.contains("secret-that-must-not-be-shown"));
    assert_eq!(credential.access_token(), "offline-access-2");
}

#[tokio::test]
async fn oauth_refuses_missing_pkce_and_cancellation_closes_the_listener() {
    let fixture = Fixture::start().await;
    fixture.peer.pkce.store(false, Ordering::Relaxed);
    assert!(oauth::begin_authorization(&fixture.resource(), "none")
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("PKCE"));
    assert!(fixture.peer.registrations.lock().unwrap().is_empty());
    fixture.peer.pkce.store(true, Ordering::Relaxed);
    let (listener, pending) = oauth::begin_authorization(&fixture.resource(), "none")
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let finish = tokio::spawn(oauth::finish_authorization(listener, pending));
    finish.abort();
    assert!(matches!(finish.await, Err(error) if error.is_cancelled()));
    assert!(tokio::net::TcpStream::connect(address).await.is_err());
    assert!(fixture.peer.tokens.lock().unwrap().is_empty());
}
