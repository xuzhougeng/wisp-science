//! Cross-platform ACP process + MCP + external-browser ownership boundary.
use super::*;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as Frame};

#[tokio::test]
async fn acp_browser_tools_keep_native_context_across_persistent_process_turns() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("fixture.rs");
    let program = temp
        .path()
        .join(format!("browser-acp{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, include_str!("../tests/fixtures/browser_acp.rs")).unwrap();
    let compiled =
        std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .arg("--edition=2021")
            .arg(&source)
            .arg("-o")
            .arg(&program)
            .output()
            .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let mut cfg = config(temp.path());
    cfg.model = None;
    let calls = Arc::new(AtomicUsize::new(0));
    let server = Server::open_with_models(cfg, models(calls.clone(), false))
        .await
        .unwrap();
    server.set_browser_auto_launch(false).await.unwrap();
    server.0.browser.listen_on("127.0.0.1:0");
    server.set_browser_enabled(true).await.unwrap();
    let bridge = server.0.browser.bridge().unwrap();
    let mut request = format!("ws://{}", bridge.addr())
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        wisp_runs::browser::EXTENSION_ORIGIN.parse().unwrap(),
    );
    let (mut extension, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    extension
        .send(Frame::Text(
            json!({"type":"ext_ready", "protocol_version":2,
                "extension_version":"0.5.1", "browser_instance":"acp-browser",
                "tabs":[{"id":99,"url":"https://example.org/private","title":"Private user tab"}],
                "tab_ids":[99], "capabilities":["tab_scope","side_panel","side_panel_updates"]
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while server
            .browser_settings()
            .await
            .unwrap()
            .status
            .extension_version
            != "0.5.1"
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let responder = tokio::spawn(async move {
        for tab in [7, 8] {
            let asked = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(Ok(Frame::Text(text))) = extension.next().await {
                        let value: Value = serde_json::from_str(&text).unwrap();
                        if value.get("id").is_some() {
                            break value;
                        }
                    }
                }
            })
            .await
            .unwrap();
            extension
                .send(Frame::Text(
                    json!({"type":"result","id":asked["id"],
                        "result":{"id":tab,"url":"https://example.org/paper","title":"Paper"}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        }
        // Keep the browser connected until all ownership assertions finish.
        extension
    });
    let marker = temp.path().join("bridge-url");
    let agent = server
        .save_acp_agent(desktop::AcpAgent {
            label: "Offline browser agent".into(),
            command: program.to_string_lossy().into(),
            args: vec![marker.to_string_lossy().into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let session = create(&server).await;
    server
        .set_conversation_options(
            PROJECT,
            &session,
            desktop::ConversationOptions {
                acp_agent: agent,
                full_access: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let client = reqwest::Client::new();
    let mut turns = Vec::new();
    let mut endpoint = String::new();
    for (index, tab) in [(1, 7), (2, 8)] {
        send(&server, &session, "Open a paper in the external browser")
            .await
            .unwrap();
        let done = wait_for(&server, &session, |s| !s.running).await;
        assert!(done.error.is_none(), "{:?}", done.error);
        let current = std::fs::read_to_string(&marker).unwrap();
        if index == 1 {
            endpoint = current;
        } else {
            assert_eq!(current, endpoint);
        }
        let scan: Value = serde_json::from_slice(
            &std::fs::read(marker.with_extension(format!("turn-{index}"))).unwrap(),
        )
        .unwrap();
        let text = scan["result"]["content"][0]["text"].as_str().unwrap();
        let scanned: Value = serde_json::from_str(text).unwrap();
        let owned = scanned["tabs"].as_array().unwrap();
        assert!(owned.iter().any(|t| t["id"] == tab), "{text}");
        assert!(!owned.iter().any(|t| t["id"] == 99), "{text}");
        // User tab metadata can be offered for explicit sharing, but reading
        // or driving that page still needs a native confirmation.
        assert_eq!(scanned["unscoped_tabs"][0]["id"], 99);
        let cleanup = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let alerts = server.browser_alerts(PROJECT).await.unwrap();
                if let Some(cleanup) = alerts
                    .cleanups
                    .into_iter()
                    .find(|c| c.tabs.iter().any(|t| t.tab_id == tab))
                {
                    break cleanup;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(cleanup.frame_id, session);
        assert_eq!(cleanup.tabs.len(), 1);
        assert!(!cleanup.turn_id.is_empty());
        turns.push(cleanup.turn_id.clone());
        server
            .dismiss_browser_tab_cleanup(&cleanup.turn_id)
            .await
            .unwrap();
        // MCP metadata remains available for the persistent process between
        // prompts, but it cannot execute another tool in the completed turn.
        let idle: Value = client
            .post(&endpoint)
            .json(&json!({"jsonrpc":"2.0","id":1,
                "method":"tools/call","params":{"name":"web_scan","arguments":{"tabs_only":true}}
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(idle["result"]["isError"], true, "{idle}");
        let listed: Value = client
            .post(&endpoint)
            .json(&json!({"jsonrpc":"2.0","id":2,
            "method":"tools/list"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "browser_setup"));
    }
    assert_ne!(turns[0], turns[1]);
    assert!(server
        .browser_alerts("another-project")
        .await
        .unwrap()
        .cleanups
        .is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let _extension = responder.await.unwrap();
    server.shutdown().await;
}
