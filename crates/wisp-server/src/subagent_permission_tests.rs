use super::*;

struct WritingChild;
#[async_trait]
impl Provider for WritingChild {
    fn name(&self) -> &str {
        "offline"
    }
    fn model(&self) -> &str {
        "offline"
    }
    async fn complete(&self, _: &[Message], _: &[ToolSchema]) -> wisp_llm::Result<Completion> {
        Ok(Completion {
            content: "Saved result".into(),
            finish_reason: Some("stop".into()),
            ..Default::default()
        })
    }
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSchema],
        sink: &mut dyn StreamSink,
    ) -> wisp_llm::Result<Completion> {
        if !messages
            .iter()
            .rev()
            .take_while(|m| m.role != wisp_llm::Role::User)
            .any(|m| m.role == wisp_llm::Role::Tool)
        {
            return Ok(Completion {
                tool_calls: vec![ToolCall {
                    id: uuid::Uuid::new_v4().to_string(),
                    kind: "function".into(),
                    function: wisp_llm::FunctionCall {
                        name: "write".into(),
                        arguments:
                            json!({"path":"answer.txt","content":"offline permission fixture"})
                                .to_string(),
                    },
                }],
                finish_reason: Some("tool_calls".into()),
                ..Default::default()
            });
        }
        sink.on_text("Saved result");
        self.complete(messages, tools).await
    }
}

async fn child(server: &Server, parent: &str) -> String {
    let child = server
        .create_conversation_with_permissions(PROJECT, false)
        .await
        .unwrap();
    server
        .0
        .store
        .set_session_dispatched_from(&child, parent)
        .await
        .unwrap();
    child
}

async fn start_child(server: &Server, frame: &str) {
    let root = server.project_root(PROJECT).await.unwrap();
    server
        .start_turn(
            PROJECT,
            &root,
            send_text(frame, &uuid::Uuid::new_v4().to_string(), "write the result"),
            channels::TurnOrigin::Subagent { unattended: true },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn session_permission_controls_an_actual_waiting_turn_and_asks_again_after_revocation() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(temp.path());
    let server = Server::open_with_models(cfg.clone(), Arc::new(|_| Box::new(WritingChild)))
        .await
        .unwrap();
    let parent = server.create_conversation(PROJECT).await.unwrap();
    let watched = child(&server, &parent).await;
    let sibling = child(&server, &parent).await;
    // Old persisted/default full_access does not grant a child's live switch.
    server
        .0
        .store
        .set_setting(&desktop::full_access_key(&watched), "1")
        .await
        .unwrap();
    start_child(&server, &watched).await;
    let pending = wait_for(&server, &watched, |s| !s.approvals.is_empty()).await;
    assert!(pending.read_only);
    let before = server
        .conversation_status(PROJECT, &watched)
        .await
        .unwrap()
        .session_permission
        .unwrap();
    assert!(!before.enabled);
    let on = server
        .set_session_permission(PROJECT, &watched, true)
        .await
        .unwrap();
    assert!(on.enabled && on.revision > before.revision);
    turn_done(&server, &watched).await;
    assert_eq!(
        std::fs::read_to_string(cfg.workspace.join("answer.txt")).unwrap(),
        "offline permission fixture"
    );
    assert!(
        !server
            .conversation_status(PROJECT, &sibling)
            .await
            .unwrap()
            .session_permission
            .unwrap()
            .enabled
    );
    assert!(
        !server
            .conversation_status(PROJECT, &parent)
            .await
            .unwrap()
            .session_permission
            .unwrap()
            .enabled
    );
    assert!(send(&server, &watched, "direct user input stays forbidden")
        .await
        .is_err());
    // The same live grant applies to a later child turn without another card.
    start_child(&server, &watched).await;
    turn_done(&server, &watched).await;
    assert!(snapshot(&server, &watched).await.approvals.is_empty());
    let off = server
        .set_session_permission(PROJECT, &watched, false)
        .await
        .unwrap();
    assert!(!off.enabled && off.revision > on.revision);
    start_child(&server, &watched).await;
    wait_for(&server, &watched, |s| !s.approvals.is_empty()).await;
    server.session(&watched).stop();
    turn_done(&server, &watched).await;
    // Enable while idle, then restart: no live grant is written to SQLite.
    server
        .set_session_permission(PROJECT, &watched, true)
        .await
        .unwrap();
    server.shutdown().await;
    drop(server);
    let reopened = Server::open_with_models(cfg, models(Arc::default(), false))
        .await
        .unwrap();
    let reset = reopened
        .conversation_status(PROJECT, &watched)
        .await
        .unwrap()
        .session_permission
        .unwrap();
    assert!(!reset.enabled && reset.revision == 0);
    reopened.shutdown().await;
}

#[tokio::test]
async fn session_permission_refuses_other_projects_archives_and_batch_tasks() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let parent = server.create_conversation(PROJECT).await.unwrap();
    let watched = child(&server, &parent).await;
    assert!(server
        .set_session_permission("other", &watched, true)
        .await
        .is_err());
    server
        .set_session_permission(PROJECT, &parent, true)
        .await
        .unwrap();
    assert!(
        !server
            .session(&watched)
            .live
            .lock()
            .unwrap()
            .session_permission
            .enabled
    );
    let archived = server.create_conversation(PROJECT).await.unwrap();
    let mut archive = wisp_dto::ResearchArchive {
        id: uuid::Uuid::new_v4().to_string(),
        project_id: PROJECT.into(),
        frame_id: archived.clone(),
        source_hash: server
            .0
            .store
            .research_archive_source(&archived)
            .await
            .unwrap()
            .1,
        title: "Archived research".into(),
        report: "Saved result".into(),
        scripts: vec![],
        files: vec![],
        created_at: 1,
        frozen_at: None,
        warnings: vec![],
    };
    server
        .0
        .store
        .save_research_archive_draft(&archive)
        .await
        .unwrap();
    archive.frozen_at = Some(2);
    server
        .0
        .store
        .freeze_research_archive(&archive)
        .await
        .unwrap();
    assert!(server
        .set_session_permission(PROJECT, &archived, true)
        .await
        .is_err());
    assert!(server
        .set_session_permission(PROJECT, "missing", true)
        .await
        .is_err());
    server
        .0
        .store
        .set_setting(&delegation::task_key(&watched), "a-reviewed-batch")
        .await
        .unwrap();
    assert!(server
        .set_session_permission(PROJECT, &watched, true)
        .await
        .is_err());
    assert!(server
        .conversation_status(PROJECT, &watched)
        .await
        .unwrap()
        .session_permission
        .is_none());
    server.shutdown().await;
}

#[tokio::test]
async fn session_permission_does_not_release_a_mandates_explicit_review() {
    let temp = tempfile::tempdir().unwrap();
    let server =
        Server::open_with_models(config(temp.path()), Arc::new(|_| Box::new(WritingChild)))
            .await
            .unwrap();
    let parent = server.create_conversation(PROJECT).await.unwrap();
    let mandate = server
        .create_mandate(wisp_dto::MandateDraft {
            project_id: PROJECT.into(),
            goal: "Review the result".into(),
            interval_secs: 86_400,
            ..Default::default()
        })
        .await
        .unwrap();
    let watched = child(&server, &parent).await;
    let frame = watched.as_str();
    server
        .0
        .store
        .set_mandate_frame(&mandate.id, Some(frame))
        .await
        .unwrap();
    server
        .set_approval_scope(PROJECT, crate::approvals::ApprovalScope::Full)
        .await
        .unwrap();
    server
        .session(frame)
        .live
        .lock()
        .unwrap()
        .allowed_tools
        .insert("write".into());
    start_child(&server, frame).await;
    wait_for(&server, frame, |s| !s.approvals.is_empty()).await;
    server
        .set_session_permission(PROJECT, frame, true)
        .await
        .unwrap();
    assert!(!snapshot(&server, frame).await.approvals.is_empty());
    assert!(server
        .session(frame)
        .live
        .lock()
        .unwrap()
        .session_permission_turn
        .is_none());
    server.session(frame).stop();
    turn_done(&server, frame).await;
    server.shutdown().await;
}

#[tokio::test]
async fn session_permission_is_live_for_desktop_and_chat_and_stale_options_cannot_grant() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(temp.path());
    let server = Server::open_with_models(cfg.clone(), Arc::new(|_| Box::new(WritingChild)))
        .await
        .unwrap();
    let frame = server.create_conversation(PROJECT).await.unwrap();
    let root = server.project_root(PROJECT).await.unwrap();
    server
        .0
        .store
        .set_setting(&desktop::full_access_key(&frame), "1")
        .await
        .unwrap();
    // A stale persisted grant is never authority, even on the first turn.
    send(&server, &frame, "write the result").await.unwrap();
    let pending = wait_for(&server, &frame, |s| !s.approvals.is_empty()).await;
    let on = server
        .set_session_permission(PROJECT, &frame, true)
        .await
        .unwrap();
    turn_done(&server, &frame).await;
    assert!(cfg.workspace.join("answer.txt").exists());
    assert!(snapshot(&server, &frame).await.approvals.is_empty());
    // Unrelated settings cannot revoke a live grant either.
    server
        .set_conversation_options(PROJECT, &frame, desktop::ConversationOptions::default())
        .await
        .unwrap();
    assert!(server.stored_options(&frame).await.unwrap().full_access);
    server
        .start_turn(
            PROJECT,
            &root,
            send_text(&frame, "explicit-chat-grant", "write again"),
            channels::TurnOrigin::Chat,
        )
        .await
        .unwrap();
    turn_done(&server, &frame).await;
    let off = server
        .set_session_permission(PROJECT, &frame, false)
        .await
        .unwrap();
    assert!(off.revision > on.revision);
    server
        .start_turn(
            PROJECT,
            &root,
            send_text(&frame, "revoked-chat-grant", "write again"),
            channels::TurnOrigin::Chat,
        )
        .await
        .unwrap();
    let waiting = wait_for(&server, &frame, |s| !s.approvals.is_empty()).await;
    server
        .set_conversation_options(
            PROJECT,
            &frame,
            desktop::ConversationOptions {
                full_access: true,
                reasoning_effort: "high".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let status = server.conversation_status(PROJECT, &frame).await.unwrap();
    assert_eq!(status.session_permission, Some(off));
    assert!(!status.options.full_access);
    assert_eq!(
        snapshot(&server, &frame).await.approvals[0].approval_id,
        waiting.approvals[0].approval_id
    );
    assert_ne!(
        pending.approvals[0].approval_id,
        waiting.approvals[0].approval_id
    );
    server.session(&frame).stop();
    turn_done(&server, &frame).await;
    server.shutdown().await;
}

#[tokio::test]
async fn session_permission_defaults_and_branch_copies_are_live_and_restart_clears_them() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(temp.path());
    let server = Server::open_with_models(cfg.clone(), Arc::new(|_| Box::new(WritingChild)))
        .await
        .unwrap();
    let older = server.create_conversation(PROJECT).await.unwrap();
    server
        .set_turn_defaults(desktop::TurnDefaults {
            full_access: true,
            ..server.turn_defaults().await.unwrap()
        })
        .await
        .unwrap();
    let source = server.create_conversation(PROJECT).await.unwrap();
    assert!(server.stored_options(&source).await.unwrap().full_access);
    assert!(!server.stored_options(&older).await.unwrap().full_access);
    let watched = child(&server, &source).await;
    assert!(!server.stored_options(&watched).await.unwrap().full_access);
    send(&server, &source, "write the result").await.unwrap();
    turn_done(&server, &source).await;
    server
        .session(&source)
        .live
        .lock()
        .unwrap()
        .allowed_tools
        .insert("write".into());
    let branch = server
        .branch_conversation(PROJECT, &source, None)
        .await
        .unwrap();
    assert!(server.stored_options(&branch).await.unwrap().full_access);
    assert!(server
        .session(&branch)
        .live
        .lock()
        .unwrap()
        .allowed_tools
        .contains("write"));
    server
        .set_session_permission(PROJECT, &branch, false)
        .await
        .unwrap();
    server.revoke_allowed_tools(PROJECT, &branch).await.unwrap();
    assert!(server.stored_options(&source).await.unwrap().full_access);
    assert!(server
        .session(&source)
        .live
        .lock()
        .unwrap()
        .allowed_tools
        .contains("write"));
    assert!(server
        .0
        .store
        .get_setting(&desktop::full_access_key(&source))
        .await
        .unwrap()
        .is_none());
    // An old version may still have left a persisted key. It cannot revive access.
    server
        .0
        .store
        .set_setting(&desktop::full_access_key(&older), "1")
        .await
        .unwrap();
    server.shutdown().await;
    drop(server);
    let reopened = Server::open_with_models(cfg, models(Arc::default(), false))
        .await
        .unwrap();
    for frame in [&source, &branch, &older, &watched] {
        assert!(!reopened.stored_options(frame).await.unwrap().full_access);
        assert_eq!(
            reopened
                .session(frame)
                .live
                .lock()
                .unwrap()
                .session_permission
                .revision,
            0
        );
    }
    // The explicit global preference continues to affect genuinely new sessions.
    let fresh = reopened.create_conversation(PROJECT).await.unwrap();
    assert!(reopened.stored_options(&fresh).await.unwrap().full_access);
    reopened.shutdown().await;
}
