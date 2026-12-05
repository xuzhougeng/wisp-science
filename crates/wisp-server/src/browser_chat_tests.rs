// Reuses the native bridge's loopback extension fixture; no browser or login.
async fn chat_fixture() -> (Arc<Bridge>, Socket, Store, tempfile::TempDir) {
    let (store, temp) = settings_store().await;
    let bridge = bridge_with(Options::default()).await;
    let mut socket = connect(&bridge, EXTENSION_ORIGIN).await.unwrap();
    hello(
        &mut socket,
        json!([
            {"id":7,"url":"https://chatgpt.com/c/one","title":"Research chat","active":true},
            {"id":8,"url":"https://gemini.google.com/app","title":"Other chat"}
        ]),
    )
    .await;
    settled(&bridge, |s| s.tabs == 2).await;
    (bridge, socket, store, temp)
}

fn chat_call(
    bridge: &Arc<Bridge>,
    store: &Store,
    action: chat::Action,
    args: Value,
    env: Arc<ShareEnv>,
) -> tokio::task::JoinHandle<ToolResult> {
    let tool = chat::ChatTool::new(bridge.clone(), store.clone(), action);
    assert_eq!(tool.minimum_approval(), Approval::Ask);
    tokio::spawn(async move { tool.run(&args, env.as_ref()).await })
}

#[tokio::test]
async fn browser_chat_sends_only_after_sharing_and_preserves_read_citations() {
    let (bridge, mut socket, store, _temp) = chat_fixture().await;
    let env = Arc::new(ShareEnv::new(true));
    let sending = chat_call(
        &bridge,
        &store,
        chat::Action::Send,
        json!({"prompt":"Compare the evidence", "switch_tab_id":7}),
        env.clone(),
    );
    for method in ["ready", "fill", "send"] {
        let request = asked(&mut socket).await;
        assert_eq!(request["tabId"], 7);
        let command: Value = serde_json::from_str(request["code"].as_str().unwrap()).unwrap();
        assert_eq!(command["cmd"], "chat");
        assert_eq!(command["method"], method);
        assert_eq!(command["expected_site"], "chatgpt");
        assert_eq!(command["expected_url"], "https://chatgpt.com/c/one");
        if method == "fill" {
            assert_eq!(command["prompt"], "Compare the evidence");
        }
        answer(&mut socket, &request, json!({"result": if method == "ready" {json!({"has_composer":true,"sending":false})} else {json!({"ok":true})}})).await;
    }
    let result = sending.await.unwrap();
    assert!(result.success, "{}", result.content);
    assert_eq!(env.prompts.lock().unwrap().len(), 1);
    assert!(bridge.state.lock().unwrap().ledgers.is_empty());
    let reading = chat_call(&bridge, &store, chat::Action::Read, json!({}), env.clone());
    let request = asked(&mut socket).await;
    let citations = json!([{"href":"https://example.org/paper","text":"Evidence"}]);
    answer(&mut socket, &request, json!({"result":{"site":"chatgpt","answer_text":"Supported with caveats","sending":false,"citations":citations}})).await;
    let result = reading.await.unwrap();
    assert!(result.success, "{}", result.content);
    let result: Value = serde_json::from_str(&result.content).unwrap();
    assert_eq!(result["answer_text"], "Supported with caveats");
    assert_eq!(result["status"], "complete");
    assert_eq!(result["citations"], citations);
    assert_eq!(env.prompts.lock().unwrap().len(), 1);
    bridge.stop();
}

#[tokio::test]
async fn browser_chat_never_implicitly_shares_or_crosses_conversations() {
    let (bridge, _socket, store, _temp) = chat_fixture().await;
    bridge.adopt("other", "", &[(8, None)]);
    let env = ShareEnv::new(false);
    let tool = chat::ChatTool::new(bridge.clone(), store.clone(), chat::Action::Read);
    for args in [
        json!({}),
        json!({"switch_tab_id":8}),
        json!({"switch_tab_id":7}),
        json!({"session":"workspace"}),
        json!({"switch_tab_id":"7"}),
    ] {
        let result = tool.run(&args, &env).await;
        assert!(!result.success, "{args}: {}", result.content);
    }
    assert_eq!(env.prompts.lock().unwrap().len(), 1);
    assert!(!bridge.owns("c", 7));
    bridge.adopt("c", "", &[(7, None)]);
    store
        .set_setting(
            "browser_url_filters",
            r#"{"block":[{"host":"chatgpt.com"}]}"#,
        )
        .await
        .unwrap();
    let result = tool.run(&json!({}), &env).await;
    assert!(
        !result.success && result.content.contains("blocked by user"),
        "{}",
        result.content
    );
    store
        .set_setting("browser_url_filters", "{}")
        .await
        .unwrap();
    bridge
        .state
        .lock()
        .unwrap()
        .link
        .as_mut()
        .unwrap()
        .capabilities
        .retain(|c| c != "chat_page_guard");
    let result = tool.run(&json!({}), &env).await;
    assert!(
        !result.success && result.content.contains("chat_page_guard"),
        "{}",
        result.content
    );
    assert!(bridge.state.lock().unwrap().pending.is_empty());
    bridge.stop();
}

#[tokio::test]
async fn browser_chat_wait_checks_actual_answer_stability_under_one_deadline() {
    let (bridge, mut socket, store, _temp) = chat_fixture().await;
    bridge.adopt("c", "", &[(7, None)]);
    for (document_ready, sending, answer_text, expected) in [
        (false, false, "answer on loading page", "waiting"),
        (true, true, "partial answer", "waiting"),
        (true, false, "", "waiting"),
        (true, false, "finished answer", "complete"),
    ] {
        let mut waiting = chat_call(
            &bridge,
            &store,
            chat::Action::Wait,
            json!({"timeout_ms":if expected == "complete" {3000} else {500}}),
            Arc::new(ShareEnv::new(true)),
        );
        let mut samples = 0;
        let result = loop {
            tokio::select! {
                biased;
                result = &mut waiting => break result.unwrap(),
                request = asked(&mut socket) => {
                    samples += 1;
                    let command: Value = serde_json::from_str(request["code"].as_str().unwrap()).unwrap();
                    assert_eq!(command["cmd"], "chat");
                    assert_eq!(command["method"], "read");
                    // The answer changes after the first sample; stability must restart.
                    let answer_text = if expected == "complete" && samples == 1 {"earlier partial text"} else {answer_text};
                    answer(&mut socket, &request, json!({"ready":document_ready,"result":{"sending":sending,"answer_text":answer_text}})).await;
                }
            }
        };
        assert!(result.success, "{}", result.content);
        let result: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(result["status"], expected);
        assert_eq!(result["ready"], expected == "complete");
        assert_eq!(result["wait"]["timed_out"], expected != "complete");
        if expected == "complete" {
            assert!(samples >= 2);
            assert!(result["elapsed_ms"].as_u64().unwrap() >= 1400);
        }
        assert!(bridge.state.lock().unwrap().pending.is_empty());
    }
    bridge.stop();
}

#[tokio::test]
async fn browser_chat_new_prompt_does_not_return_the_previous_answer() {
    let (bridge, mut socket, store, _temp) = chat_fixture().await;
    bridge.adopt("c", "", &[(7, None)]);
    let env = Arc::new(ShareEnv::new(true));
    let sending = chat_call(
        &bridge,
        &store,
        chat::Action::Send,
        json!({"prompt":"Again"}),
        env.clone(),
    );
    for method in ["ready", "fill", "send"] {
        let request = asked(&mut socket).await;
        let page = if method == "ready" {
            json!({"has_composer":true,"sending":false,"last":{"text":"Same answer"},"answer_count":1})
        } else {
            json!({"ok":true})
        };
        answer(&mut socket, &request, json!({"result":page})).await;
    }
    assert!(sending.await.unwrap().success);
    for (count, expected) in [(1, "waiting"), (2, "complete")] {
        let reading = chat_call(&bridge, &store, chat::Action::Read, json!({}), env.clone());
        let request = asked(&mut socket).await;
        answer(
            &mut socket,
            &request,
            json!({"result":{"answer_text":"Same answer","answer_count":count,"sending":false}}),
        )
        .await;
        let result = reading.await.unwrap();
        assert!(result.success, "{}", result.content);
        let result: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(result["status"], expected);
        assert_eq!(
            result["answer_text"],
            if count == 1 { "" } else { "Same answer" }
        );
    }
    bridge.stop();
}

#[tokio::test]
async fn browser_chat_stops_before_mutation_for_login_captcha_and_busy_composer() {
    let (bridge, mut socket, store, _temp) = chat_fixture().await;
    bridge.adopt("c", "", &[(7, None)]);
    for (page, document_ready, expected) in [
        (
            json!({"has_composer":true,"sending":true}),
            true,
            "still generating",
        ),
        (json!({"has_composer":false}), true, "not ready"),
        (json!({"has_composer":true}), false, "not ready"),
        (json!({"blocked":"login"}), true, "sign-in"),
        (json!({"blocked":"captcha"}), true, "human"),
    ] {
        let sending = chat_call(
            &bridge,
            &store,
            chat::Action::Send,
            json!({"prompt":"Hello"}),
            Arc::new(ShareEnv::new(true)),
        );
        let request = asked(&mut socket).await;
        answer(
            &mut socket,
            &request,
            json!({"ready":document_ready,"result":page}),
        )
        .await;
        let result = sending.await.unwrap();
        assert!(
            !result.success && result.content.contains(expected),
            "{}",
            result.content
        );
        assert!(bridge.state.lock().unwrap().pending.is_empty());
    }
    let handoff = bridge.needs_human();
    assert_eq!(handoff.len(), 1);
    assert_eq!(handoff[0].tab_id, 7);
    assert_eq!(handoff[0].frame_id, "c");
    assert_eq!(handoff[0].reason, "captcha_challenge");
    let tool = chat::ChatTool::new(bridge.clone(), store, chat::Action::Send);
    let result = tool
        .run(
            &json!({"prompt":"Do not bypass captcha"}),
            &ShareEnv::new(true),
        )
        .await;
    assert!(!result.success);
    assert!(bridge.state.lock().unwrap().pending.is_empty());
    bridge.stop();
}

#[tokio::test]
async fn browser_chat_rechecks_navigation_ownership_pause_and_connection_between_steps() {
    for change in [
        "navigation",
        "ownership",
        "pause",
        "connection",
        "fill_failure",
    ] {
        let (bridge, mut socket, store, _temp) = chat_fixture().await;
        bridge.adopt("c", "", &[(7, None)]);
        let sending = chat_call(
            &bridge,
            &store,
            chat::Action::Send,
            json!({"prompt":"Private"}),
            Arc::new(ShareEnv::new(true)),
        );
        let request = asked(&mut socket).await;
        answer(
            &mut socket,
            &request,
            json!({"result":{"has_composer":true,"sending":false}}),
        )
        .await;
        let request = asked(&mut socket).await;
        {
            let mut state = bridge.state.lock().unwrap();
            match change {
                "navigation" => state.tabs[0].url = "https://gemini.google.com/app".into(),
                "ownership" => {
                    state.owned.remove("c");
                }
                "pause" => state.link.as_mut().unwrap().paused = true,
                "connection" => {
                    // Resolve the old in-flight fill before simulating a new link.
                    let pending = state
                        .pending
                        .remove(request["id"].as_str().unwrap())
                        .unwrap();
                    state.link.as_mut().unwrap().id += 1;
                    pending
                        .send(Ok(Reply {
                            value: json!({"ok":true}),
                            ready: Some(true),
                            wait: None,
                            new_tabs: vec![],
                        }))
                        .unwrap_or_else(|_| panic!("pending fill"));
                }
                _ => {}
            }
        }
        if change != "connection" {
            answer(
                &mut socket,
                &request,
                json!({"result":{"ok":change != "fill_failure"}}),
            )
            .await;
        }
        let result = sending.await.unwrap();
        assert!(!result.success, "{change}: {}", result.content);
        assert!(bridge.state.lock().unwrap().pending.is_empty());
        bridge.stop();
    }
}

#[tokio::test]
async fn browser_chat_cancel_drops_pending_reply_and_invalid_prompt_never_contacts_browser() {
    let (bridge, mut socket, store, _temp) = chat_fixture().await;
    bridge.adopt("c", "", &[(7, None)]);
    let tool = chat::ChatTool::new(bridge.clone(), store.clone(), chat::Action::Send);
    for prompt in [" ".to_owned(), "x".repeat(MAX_SCRIPT_BYTES + 1)] {
        let result = tool
            .run(&json!({"prompt":prompt}), &ShareEnv::new(true))
            .await;
        assert!(!result.success && result.content.contains("prompt"));
    }
    let env = Arc::new(ShareEnv::new(true));
    let sending = chat_call(
        &bridge,
        &store,
        chat::Action::Send,
        json!({"prompt":"Stop before filling"}),
        env.clone(),
    );
    let request = asked(&mut socket).await;
    env.stopped.store(true, Ordering::Relaxed);
    let result = tokio::time::timeout(Duration::from_secs(1), sending)
        .await
        .unwrap()
        .unwrap();
    assert!(!result.success && result.content.contains("stopped"));
    assert!(bridge.state.lock().unwrap().pending.is_empty());
    answer(
        &mut socket,
        &request,
        json!({"result":{"has_composer":true,"sending":false}}),
    )
    .await;
    bridge.stop();
}
