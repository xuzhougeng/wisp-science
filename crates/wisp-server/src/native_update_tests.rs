//! No network, native command, real job or installed application is used here.
use super::*;

#[tokio::test]
async fn native_install_refuses_live_work_in_any_conversation_and_pending_approvals() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(root.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let id = create(&server).await;
    let session = server.session(&id);
    drop(server.update_install_gate().await.unwrap());
    for state in [
        "running",
        "timer",
        "review",
        "suggesting",
        "proposing",
        "approval",
    ] {
        {
            let mut live = session.live.lock().unwrap();
            match state {
                "running" => live.running = true,
                "timer" => live.timer_open = true,
                "review" => live.reviewing = true,
                "suggesting" => live.suggesting = true,
                "proposing" => live.proposing = true,
                _ => {
                    live.approvals.insert(
                        "approval".into(),
                        (
                            wisp_dto::PendingToolApproval {
                                approval_id: "approval".into(),
                                frame_id: id.clone(),
                                message: "Allow shell?".into(),
                                tool: "shell".into(),
                                preview: String::new(),
                            },
                            tokio::sync::oneshot::channel().0,
                        ),
                    );
                }
            }
        }
        let error = server.update_install_gate().await.unwrap_err().to_string();
        assert!(
            error.contains("turn, approval and review"),
            "{state}: {error}"
        );
        *session.live.lock().unwrap() = Default::default();
        drop(server.update_install_gate().await.unwrap());
    }
    server.shutdown().await;
}

#[tokio::test]
async fn native_install_refuses_persisted_jobs_even_without_a_loaded_session() {
    for status in [
        wisp_store::RunStatus::Submitted,
        wisp_store::RunStatus::Running,
        wisp_store::RunStatus::Cancelling,
    ] {
        let root = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(config(root.path()), models(Arc::default(), false))
            .await
            .unwrap();
        let mut run =
            wisp_store::RunRecord::new("active-job", PROJECT, "local", "Offline fixture", "script");
        run.status = status;
        server.0.store.create_run(&run).await.unwrap();
        assert!(server.0.sessions.lock().unwrap().is_empty());
        let error = server.update_install_gate().await.unwrap_err().to_string();
        assert!(error.contains("Run Manager job"), "{status:?}: {error}");
        server.shutdown().await;
    }
}

#[tokio::test]
async fn native_install_admission_prevents_tool_installs_and_respects_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(root.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let operation = server.0.admission.read().await;
    assert!(server.update_install_gate().await.is_err());
    drop(operation);
    let gate = server.update_install_gate().await.unwrap();
    assert!(server.0.admission.try_read().is_err());
    let error = server
        .install_toolchain(vec!["python".into()])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("current app operation"), "{error}");
    assert!(!crate::toolchain::is_running(&server.0.toolchain));
    drop(gate);
    assert!(server.gpui_update_prepare_restart().is_err());
    #[cfg(not(target_os = "macos"))]
    assert!(server.gpui_update_install("9.8.7", 0).await.is_err());
    server.shutdown().await;
    assert!(server.update_install_gate().await.is_err());
    assert!(server.track_desktop_work().await.is_err());
    assert!(server
        .install_toolchain(vec!["python".into()])
        .await
        .is_err());
    let runtime_calls = [
        server
            .start_runtime(
                PROJECT,
                "not-loaded",
                crate::desktop::RuntimeLanguage::Python,
            )
            .await
            .map(|_| ()),
        server
            .restart_runtime(PROJECT, "not-loaded", "runtime")
            .await
            .map(|_| ()),
        server
            .run_in_runtime(PROJECT, "not-loaded", "runtime", "print(1)")
            .await
            .map(|_| ()),
        server
            .run_script_in_runtime(PROJECT, "not-loaded", "runtime", "analysis.py")
            .await
            .map(|_| ()),
        server
            .runtime_objects(PROJECT, "not-loaded", "runtime")
            .await
            .map(|_| ()),
    ];
    for reply in runtime_calls {
        assert_eq!(reply.unwrap_err().to_string(), "Host is shutting down");
    }
}

#[tokio::test]
async fn cancelling_a_manual_review_releases_the_install_guard() {
    struct WaitingReview(Arc<tokio::sync::Notify>);
    #[async_trait]
    impl Provider for WaitingReview {
        fn name(&self) -> &str {
            "offline"
        }
        fn model(&self) -> &str {
            "offline"
        }
        async fn complete(&self, _: &[Message], _: &[ToolSchema]) -> wisp_llm::Result<Completion> {
            self.0.notify_one();
            std::future::pending().await
        }
        async fn stream(
            &self,
            _: &[Message],
            _: &[ToolSchema],
            _: &mut dyn StreamSink,
        ) -> wisp_llm::Result<Completion> {
            panic!("a manual review never runs a turn")
        }
    }
    let root = tempfile::tempdir().unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let server = Server::open_with_models(
        config(root.path()),
        Arc::new(move |_| Box::new(WaitingReview(signal.clone()))),
    )
    .await
    .unwrap();
    let id = create(&server).await;
    server
        .0
        .store
        .append_message(&id, 1, &Message::user("Check this"))
        .await
        .unwrap();
    server
        .0
        .store
        .append_message(&id, 2, &Message::assistant("Answer with evidence"))
        .await
        .unwrap();
    let host = server.clone();
    let review = tokio::spawn(async move { host.review_conversation(PROJECT, &id).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    assert_eq!(server.0.desktop_work.load(Ordering::SeqCst), 1);
    assert!(server.update_install_gate().await.is_err());
    // Tracking reviews does not hold the admission lock for the model's wait.
    assert!(server.0.admission.try_write().is_ok());
    review.abort();
    assert!(review.await.unwrap_err().is_cancelled());
    assert_eq!(server.0.desktop_work.load(Ordering::SeqCst), 0);
    drop(server.update_install_gate().await.unwrap());
    server.shutdown().await;
}
