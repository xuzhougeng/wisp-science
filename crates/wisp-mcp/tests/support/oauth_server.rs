//! Offline authorization and MCP peer shared by protocol and native-host tests.
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::any,
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

pub struct Peer {
    pub root: String,
    pub tokens: Mutex<Vec<HashMap<String, String>>>,
    pub registrations: Mutex<Vec<Value>>,
    pub fail_refresh: AtomicBool,
    pub malformed_refresh: AtomicBool,
    pub pkce: AtomicBool,
}

pub struct Fixture {
    pub peer: Arc<Peer>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = Arc::new(Peer {
            root: format!("http://{}", listener.local_addr().unwrap()),
            tokens: Mutex::default(),
            registrations: Mutex::default(),
            fail_refresh: AtomicBool::new(false),
            malformed_refresh: AtomicBool::new(false),
            pkce: AtomicBool::new(true),
        });
        let app = Router::new().fallback(any(handle)).with_state(peer.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { peer, task }
    }

    pub fn resource(&self) -> String {
        format!("{}/mcp", self.peer.root)
    }
}

async fn handle(
    State(peer): State<Arc<Peer>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match uri.path() {
        "/mcp" => {
            if headers.get("authorization").is_none() {
                return (StatusCode::UNAUTHORIZED, [("www-authenticate", format!("Bearer resource_metadata=\"{}/metadata\", scope=\"files:read\"", peer.root))], "").into_response();
            }
            if method != Method::POST { return StatusCode::METHOD_NOT_ALLOWED.into_response(); }
            let input: Value = serde_json::from_slice(&body).unwrap();
            let Some(id) = input.get("id") else { return StatusCode::ACCEPTED.into_response(); };
            let result = match input["method"].as_str().unwrap_or("") {
                "initialize" => json!({"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}, "serverInfo":{"name":"offline", "version":"1"}}),
                "tools/list" => json!({"tools":[{"name":"fixture_read", "description":"Read fixture", "inputSchema":{"type":"object", "properties":{}}}]}),
                _ => json!({}),
            };
            Json(json!({"jsonrpc":"2.0", "id":id, "result":result})).into_response()
        }
        "/metadata" => Json(json!({"resource": format!("{}/mcp", peer.root), "authorization_servers":[format!("{}/tenant", peer.root)], "scopes_supported":["files:read", "files:write"]})).into_response(),
        // Exercise both OAuth metadata and path-appended OIDC fallback.
        "/.well-known/oauth-authorization-server/tenant" | "/.well-known/openid-configuration/tenant" => StatusCode::NOT_FOUND.into_response(),
        "/tenant/.well-known/openid-configuration" => Json(json!({
            "issuer": format!("{}/tenant", peer.root),
            "authorization_endpoint": format!("{}/authorize", peer.root),
            "token_endpoint": format!("{}/token", peer.root),
            "registration_endpoint": format!("{}/register", peer.root),
            "code_challenge_methods_supported": if peer.pkce.load(Ordering::Relaxed) { vec!["S256"] } else { vec![] },
        })).into_response(),
        "/register" => {
            peer.registrations.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            Json(json!({"client_id":"offline-client"})).into_response()
        }
        "/token" => {
            let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
            let refresh = form.get("grant_type").map(String::as_str) == Some("refresh_token");
            peer.tokens.lock().unwrap().push(form);
            if refresh && peer.fail_refresh.load(Ordering::Relaxed) {
                // A malicious/erroring endpoint can echo secrets. The client
                // must not copy this body into a user-facing failure.
                return (StatusCode::BAD_REQUEST, "secret-that-must-not-be-shown").into_response();
            }
            if refresh && peer.malformed_refresh.load(Ordering::Relaxed) {
                return Json(json!({"token_type":"Bearer", "access_token":"offline-access-new",
                    "expires_in":"secret-that-must-not-be-shown"})).into_response();
            }
            Json(json!({"access_token": if refresh { "offline-access-2" } else { "offline-access-1" },
                "refresh_token": if refresh { "offline-refresh-2" } else { "offline-refresh-1" },
                "token_type":"Bearer", "expires_in": if refresh { 3600 } else { 30 }
            })).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

pub fn callback(authorization_url: &str, state_override: Option<&str>) -> String {
    let url = url::Url::parse(authorization_url).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let mut callback = url::Url::parse(&query["redirect_uri"]).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", "offline-code")
        .append_pair("state", state_override.unwrap_or(&query["state"]));
    callback.to_string()
}
