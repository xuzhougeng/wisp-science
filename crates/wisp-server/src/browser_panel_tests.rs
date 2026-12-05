use super::*;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn fixture(write: bool) -> (Server, Arc<Bridge>, Socket, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(
        crate::tests::config(temp.path()),
        crate::tests::models(Arc::default(), write),
    )
    .await
    .unwrap();
    server.0.browser.listen_on("127.0.0.1:0");
    server.set_browser_enabled(true).await.unwrap();
    server.browser_panel_window("window-one", Some(crate::PROJECT.into()), true);
    let bridge = server.0.browser.bridge().unwrap();
    let mut request = format!("ws://{}", bridge.addr())
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", EXTENSION_ORIGIN.parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    hello(&mut socket, "browser-one").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while bridge.state.lock().unwrap().browser_instance.as_deref() != Some("browser-one") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    (server, bridge, socket, temp)
}

async fn hello(socket: &mut Socket, instance: &str) {
    send_message(socket, json!({"type":"ext_ready","protocol_version":2,"extension_version":"0.5.1",
        "browser_instance":instance,"capabilities":["side_panel","side_panel_updates","tab_scope","chat_turn","chat_page_guard"],
        "tabs":[{"id":7,"url":"https://example.org/paper","title":"Research paper","active":true}]})).await;
}

async fn send_message(socket: &mut Socket, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

async fn next(socket: &mut Socket) -> Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Message::Text(value) = socket.next().await.unwrap().unwrap() {
                return serde_json::from_str(&value).unwrap();
            }
        }
    })
    .await
    .expect("side-panel response")
}

fn question(id: &str, session: Option<&str>) -> Value {
    json!({"type":"side_ask","id":id,"session_id":session,"question":"Summarize the evidence",
        "page":{"tab_id":7,"url":"https://example.org/paper","title":"Research paper","text":"Methods: 12 samples.","selection":"12 samples"}})
}

async fn until(socket: &mut Socket, kind: &str) -> (Value, Vec<Value>) {
    let mut seen = Vec::new();
    loop {
        let event = next(socket).await;
        if event["type"] == kind {
            return (event, seen);
        }
        assert_ne!(event["type"], "side_error", "{event}");
        seen.push(event);
    }
}

#[tokio::test]
async fn native_browser_panel_routes_focus_and_clears_home_or_closed_windows() {
    let (server, _bridge, mut socket, _temp) = fixture(false).await;
    server.browser_panel_window("background", Some("invalid".into()), false);
    send_message(&mut socket, question("first", None)).await;
    let (done, events) = until(&mut socket, "side_done").await;
    let session = done["session_id"].as_str().unwrap();
    assert_eq!(done["answer"], "Saved result");
    assert!(events.iter().any(|event| event["type"] == "side_delta"));
    assert_eq!(
        server
            .0
            .store
            .frame_project_id(session)
            .await
            .unwrap()
            .as_deref(),
        Some(crate::PROJECT)
    );
    let messages = server.0.store.load_messages(session).await.unwrap();
    let prompt = messages
        .iter()
        .find(|m| m.role == wisp_llm::Role::User)
        .unwrap()
        .content
        .as_text();
    assert!(
        prompt.contains("untrusted web content")
            && prompt.contains("Methods: 12 samples.")
            && prompt.contains("<selection>")
    );
    server.browser_panel_window("home", None, true);
    server.forget_browser_panel_window("window-one"); // A stale close does not replace the focused window.
    send_message(&mut socket, question("no-project", None)).await;
    assert_eq!(next(&mut socket).await["type"], "side_error");
    // Continuing stays with its original project even while Home has focus.
    send_message(&mut socket, question("continue", Some(session))).await;
    let (done, _) = until(&mut socket, "side_done").await;
    assert_eq!(done["session_id"], session);
    server.browser_panel_window("two", Some(crate::PROJECT.into()), true);
    server.forget_browser_panel_window("two");
    send_message(&mut socket, question("closed", None)).await;
    assert_eq!(next(&mut socket).await["type"], "side_error");
    server.shutdown().await;
}

#[tokio::test]
async fn native_browser_panel_asks_before_write_and_scopes_approval_to_its_turn() {
    let (server, bridge, mut socket, temp) = fixture(true).await;
    // A browser turn must still ask when new desktop conversations use full access.
    server
        .set_turn_defaults(crate::desktop::TurnDefaults {
            full_access: true,
            ..server.turn_defaults().await.unwrap()
        })
        .await
        .unwrap();
    send_message(&mut socket, question("write", None)).await;
    let (approval, before) = until(&mut socket, "side_approval").await;
    let started = before.iter().find(|e| e["type"] == "side_started").unwrap();
    let session = started["session_id"].as_str().unwrap().to_owned();
    server
        .set_session_permission(crate::PROJECT, &session, true)
        .await
        .unwrap();
    assert!(!server
        .session(&session)
        .live
        .lock()
        .unwrap()
        .approvals
        .is_empty());
    assert_eq!(approval["tool"], "write");
    assert_eq!(approval["session_scope"], true);
    assert!(!temp.path().join("workspace/answer.txt").exists());
    send_message(&mut socket, json!({"type":"side_approval_response","id":"wrong-turn","approval_id":approval["approval_id"],"approved":true})).await;
    let error = next(&mut socket).await;
    assert_eq!(error["type"], "side_error");
    assert!(!server
        .session(&session)
        .live
        .lock()
        .unwrap()
        .approvals
        .is_empty());
    send_message(&mut socket, json!({"type":"side_approval_response","id":"write","approval_id":approval["approval_id"],"approved":true,"scope":"session"})).await;
    let (done, events) = until(&mut socket, "side_done").await;
    assert_eq!(done["answer"], "Saved result");
    assert!(temp.path().join("workspace/answer.txt").exists());
    assert!(server
        .session(&session)
        .live
        .lock()
        .unwrap()
        .allowed_tools
        .contains("write"));
    assert!(events
        .iter()
        .any(|e| e["type"] == "side_tool" && e["state"] == "finished"));
    assert!(events
        .iter()
        .all(|e| e.get("arguments").is_none() && e.get("content").is_none()));
    assert!(bridge.owns(&session, 7));
    assert!(bridge
        .state
        .lock()
        .unwrap()
        .ledgers
        .values()
        .all(|ledger| !ledger.tabs.iter().any(|t| t.tab == 7)));
    // New chat may use the same user tab, but never inherits the old approval.
    send_message(&mut socket, question("new-chat", None)).await;
    let (approval, events) = until(&mut socket, "side_approval").await;
    let new_session = events.iter().find(|e| e["type"] == "side_started").unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(new_session, session);
    assert!(!bridge.owns(&session, 7) && bridge.owns(&new_session, 7));
    send_message(
        &mut socket,
        json!({"type":"side_stop","session_id":new_session}),
    )
    .await;
    let (done, _) = until(&mut socket, "side_done").await;
    assert_eq!(done["answer"], "");
    assert_eq!(done["stopped"], true);
    assert!(server
        .session(&new_session)
        .live
        .lock()
        .unwrap()
        .approvals
        .is_empty());
    assert!(server
        .session(&new_session)
        .turn_observers
        .lock()
        .unwrap()
        .is_empty());
    assert!(!approval["approval_id"].as_str().unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn native_browser_panel_cannot_continue_stop_or_approve_a_desktop_conversation() {
    let (server, bridge, mut socket, _temp) = fixture(false).await;
    let desktop = server.create_conversation(crate::PROJECT).await.unwrap();
    let live = server.session(&desktop);
    live.live.lock().unwrap().running = true;
    live.live.lock().unwrap().turn_id = "desktop-turn".into();
    let connection = bridge.state.lock().unwrap().link.as_ref().unwrap().id;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle(
        &server,
        &bridge,
        &Request {
            connection,
            reply: tx.clone(),
            message: json!({"type":"side_stop","session_id":desktop}),
        },
    )
    .await
    .unwrap();
    assert!(!live.cancel.load(Ordering::Relaxed));
    send_message(&mut socket, question("intrude", Some(&desktop))).await;
    let error = next(&mut socket).await;
    assert_eq!(error["type"], "side_error");
    assert!(error["error"].as_str().unwrap().contains("not created"));
    assert!(handle(&server, &bridge, &Request {connection, reply:tx, message:json!({"type":"side_approval_response","id":"intrude","approval_id":"desktop-approval","approved":true})}).await.is_err());
    live.live.lock().unwrap().running = false;
    // Naming a tab already granted to that desktop conversation also fails.
    bridge.adopt(&desktop, "", &[(7, None)]);
    send_message(&mut socket, question("private-tab", None)).await;
    let error = next(&mut socket).await;
    assert_eq!(error["type"], "side_error");
    assert!(error["error"]
        .as_str()
        .unwrap()
        .contains("another conversation"));
    server.shutdown().await;
}

#[tokio::test]
async fn native_browser_panel_browser_restart_drops_tab_grants_and_rejects_old_sessions() {
    let (server, bridge, mut socket, _temp) = fixture(false).await;
    send_message(&mut socket, question("one", None)).await;
    let (done, _) = until(&mut socket, "side_done").await;
    let session = done["session_id"].as_str().unwrap();
    assert!(bridge.owns(session, 7));
    hello(&mut socket, "browser-two").await;
    send_message(&mut socket, question("old-session", Some(session))).await;
    let error = next(&mut socket).await;
    assert_eq!(error["type"], "side_error");
    assert!(!bridge.owns(session, 7));
    assert!(bridge.state.lock().unwrap().cleanups.is_empty());
    // An extension without an instance id must not inherit a known browser's identity.
    hello(&mut socket, "").await;
    send_message(&mut socket, question("no-instance", Some(session))).await;
    assert_eq!(next(&mut socket).await["type"], "side_error");
    assert!(bridge.state.lock().unwrap().browser_instance.is_none());
    send_message(&mut socket, question("new-browser", None)).await;
    assert_eq!(
        until(&mut socket, "side_done").await.0["answer"],
        "Saved result"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn native_browser_panel_rejects_changed_pages_and_blocked_hosts() {
    let (server, bridge, mut socket, _temp) = fixture(false).await;
    let mut changed = question("changed", None);
    changed["page"]["url"] = json!("https://example.org/other");
    send_message(&mut socket, changed).await;
    assert_eq!(next(&mut socket).await["type"], "side_error");
    assert!(bridge.state.lock().unwrap().owned.is_empty());
    server
        .0
        .store
        .set_setting(
            "browser_url_filters",
            r#"{"block":[{"host":"example.org"}]}"#,
        )
        .await
        .unwrap();
    send_message(&mut socket, question("blocked", None)).await;
    let error = next(&mut socket).await;
    assert!(error["error"].as_str().unwrap().contains("blocked by user"));
    server.shutdown().await;
}

#[tokio::test]
async fn native_browser_panel_disconnect_releases_observer_but_keeps_desktop_turn() {
    let (server, bridge, mut socket, _temp) = fixture(true).await;
    send_message(&mut socket, question("pending", None)).await;
    let (_, events) = until(&mut socket, "side_approval").await;
    let session = events
        .iter()
        .find(|event| event["type"] == "side_started")
        .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(socket);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !bridge.connected()
                && server
                    .session(&session)
                    .turn_observers
                    .lock()
                    .unwrap()
                    .is_empty()
                && server.0.browser.panel.active.lock().unwrap().is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(server.session(&session).live.lock().unwrap().running);
    assert!(!server
        .session(&session)
        .live
        .lock()
        .unwrap()
        .approvals
        .is_empty());
    server.session(&session).stop();
    server.shutdown().await;
}
