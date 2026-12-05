//! Cross-platform process tests for the native workflow/ACP boundary.
use super::*;
use std::time::Duration;

#[tokio::test]
async fn workflow_acp_import_requires_the_selected_agent_and_preserves_its_binding() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("webview").join("wisp.sqlite");
    let webview = wisp_store::Store::open_application(&database)
        .await
        .unwrap();
    webview.set_setting("acp_agent_profiles", &json!([{
        "id":"worker", "label":"Worker", "command":"not-an-installed-program", "args":["--acp"]
    }]).to_string()).await.unwrap();
    let template = |id: &str, task: serde_json::Value| {
        json!({
            "id":id,"name":id,"proposal":{"goal":"Inspect","approval_policy":"review_all","tasks":[task]}
        })
    };
    let task = json!({"id":"inspect", "instruction":"Inspect files", "capabilities":["project_read"],
        "executor":{"kind":"acp","profile_id":"worker"}, "budget":{"max_tokens":1000}, "timeout_secs":60});
    let mut missing = task.clone();
    missing["executor"]["profile_id"] = json!("gone");
    let mut external = task.clone();
    external["executor"]["kind"] = json!("external");
    let mut ambiguous = task.clone();
    ambiguous["model_tier"] = json!("fast");
    webview
        .set_setting(
            "workflow_templates",
            &json!([
                template("Available", task),
                template("Missing", missing),
                template("External", external),
                template("Ambiguous", ambiguous)
            ])
            .to_string(),
        )
        .await
        .unwrap();
    drop(webview);
    settle_webview_database(&database).await;
    let before = std::fs::read(&database).unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    assert!(preview.settings.contains(&"acp_agents".into()));
    let planned = preview
        .groups
        .iter()
        .find(|group| group.group == "workflows")
        .unwrap();
    assert_eq!(planned.items, ["Available"]);
    assert!(planned.held.contains(&(
        "Missing".into(),
        desktop::WebViewHold::AcpAgent("gone".into())
    )));
    assert!(planned
        .held
        .contains(&("External".into(), desktop::WebViewHold::Executor)));
    assert!(planned
        .held
        .iter()
        .any(|(name, why)| name == "Ambiguous" && matches!(why, desktop::WebViewHold::Refused(_))));
    let skipped = server
        .import_webview(&database, &[], &["workflows".into()], &[])
        .await
        .unwrap();
    assert!(skipped.groups[0].items.is_empty());
    assert!(skipped.groups[0].held.contains(&(
        "Available".into(),
        desktop::WebViewHold::AcpAgent("worker".into())
    )));
    let imported = server
        .import_webview(
            &database,
            &[],
            &["acp_agents".into(), "workflows".into()],
            &[],
        )
        .await
        .unwrap();
    assert_eq!(imported.groups[0].items, ["Available"]);
    let workflows = server.workflows().await.unwrap();
    let task = &workflows
        .iter()
        .find(|workflow| workflow.id == "Available")
        .unwrap()
        .tasks[0];
    assert_eq!(task.agent.acp_agent_id.as_deref(), Some("worker"));
    assert_eq!(task.agent.max_tokens, Some(1000));
    assert_eq!(task.agent.timeout_secs, Some(60));
    assert!(task.agent.model.is_none() && task.agent.profile_id.is_none());
    assert_eq!(
        crate::acp_agents::list(&server.0.store).await[0].command,
        "not-an-installed-program"
    );
    assert_eq!(std::fs::read(&database).unwrap(), before);
    let repeated = server
        .import_webview(
            &database,
            &[],
            &["acp_agents".into(), "workflows".into()],
            &[],
        )
        .await
        .unwrap();
    assert!(repeated.groups.is_empty() && repeated.settings.is_empty());
    server.shutdown().await;
}

async fn finished(server: &Server, session: &str, status: &str) -> desktop::DelegatedBatch {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let rows = server.delegated_batches(PROJECT, session).await.unwrap();
            if !rows[0].running() && rows[0].status != "draft" {
                assert_eq!(rows[0].status, status, "{rows:?}");
                return rows[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("ACP workflow must finish within its bound")
}

#[tokio::test]
async fn workflow_acp_runs_retries_and_stops_without_a_native_model() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("fixture.rs");
    let program = temp
        .path()
        .join(format!("workflow-acp{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, include_str!("../tests/fixtures/workflow_acp.rs")).unwrap();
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
    let agent = server
        .save_acp_agent(desktop::AcpAgent {
            id: String::new(),
            label: "Offline agent".into(),
            command: program.to_string_lossy().into(),
            args: vec![temp.path().join("retry-marker").to_string_lossy().into()],
        })
        .await
        .unwrap();
    let agent_config = server
        .acp_agents()
        .await
        .into_iter()
        .find(|row| row.agent.id == agent)
        .unwrap()
        .agent;
    let template = |name: &str, instructions: &str, seconds: Option<u64>| desktop::Workflow {
        id: String::new(),
        name: name.into(),
        description: String::new(),
        goal: "Read local data".into(),
        context: String::new(),
        conversion: None,
        approval: desktop::WorkflowApproval::ReviewAll,
        tasks: vec![desktop::WorkflowTask {
            title: "Read".into(),
            instructions: instructions.into(),
            capabilities: vec!["project_read".into()],
            agent: desktop::WorkflowAgentSettings {
                acp_agent_id: Some(agent.clone()),
                max_tokens: Some(100),
                timeout_secs: seconds,
                ..Default::default()
            },
            ..Default::default()
        }],
    };
    let saved = server
        .save_workflow(template("ACP workflow", "Read local data", None))
        .await
        .unwrap();
    let workflow = saved.last().unwrap().id.clone();
    let draft = server.draft_workflow(PROJECT, &workflow).await.unwrap();
    assert!(!draft.started);
    // A cosmetic rename preserves the approved program and arguments.
    server
        .save_acp_agent(desktop::AcpAgent {
            label: "Renamed agent".into(),
            ..agent_config.clone()
        })
        .await
        .unwrap();
    server
        .approve_delegated_batch(&draft.session, &draft.batch)
        .await
        .unwrap();
    let done = finished(&server, &draft.session, "succeeded").await;
    let task = &done.tasks[0];
    assert_eq!(task.acp_agent.as_deref(), Some("Renamed agent"));
    assert_eq!(task.summary.as_deref(), Some("from ACP"));
    assert_eq!(task.input_tokens, 42);
    let child = task.conversation.as_ref().unwrap();
    let binding = server
        .0
        .store
        .get_acp_session(child)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding.agent_profile_id, agent);
    assert!(binding.agent_session_id.starts_with("fixture-"));
    assert!(server.session(child).acp.lock().await.is_none());
    let attempts = server
        .0
        .store
        .list_agent_workflow_attempts(&draft.batch)
        .await
        .unwrap();
    assert_eq!(
        attempts[0].agent_session_id.as_deref(),
        Some(binding.agent_session_id.as_str())
    );
    assert_eq!(attempts[0].cost_microunits, 20_000);
    assert!(server
        .0
        .store
        .get_acp_session(&draft.session)
        .await
        .unwrap()
        .is_none());

    // Research uses the same frozen connector grant with no native model.
    server
        .0
        .store
        .set_setting(
            "specialists",
            &json!([{
                "id":"papers","name":"Papers","instructions":"Use PubMed","connectors":["pubmed"]
            }])
            .to_string(),
        )
        .await
        .unwrap();
    let mut research = template("ACP research", "inspect-research-tools", None);
    research.tasks[0]
        .capabilities
        .push("literature_search".into());
    research.tasks[0].agent.expert = Some("papers".into());
    let saved = server.save_workflow(research).await.unwrap();
    let research = server
        .draft_workflow(PROJECT, &saved.last().unwrap().id)
        .await
        .unwrap();
    server
        .approve_delegated_batch(&research.session, &research.batch)
        .await
        .unwrap();
    let researched = finished(&server, &research.session, "succeeded").await;
    assert_eq!(researched.tasks[0].summary.as_deref(), Some("from ACP"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    // A selected template keeps its ACP binding even with no native model.
    struct SelectedEnv {
        root: std::path::PathBuf,
        frame: String,
    }
    #[async_trait]
    impl wisp_tools::ToolEnv for SelectedEnv {
        fn project_root(&self) -> &Path {
            &self.root
        }
        fn project_id(&self) -> Option<&str> {
            Some(PROJECT)
        }
        fn frame_id(&self) -> Option<&str> {
            Some(&self.frame)
        }
        fn turn_id(&self) -> Option<&str> {
            Some("selected-acp")
        }
        fn approval_bypass(&self) -> bool {
            true
        }
        async fn confirm(&self, _: &str) -> bool {
            true
        }
        async fn emit(&self, _: wisp_tools::ToolEvent) {}
    }
    let selected_template = server
        .workflows()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.id == workflow)
        .unwrap();
    let selected_frame = server.create_conversation(PROJECT).await.unwrap();
    let selected_request = dto::SendRequest {
        session_id: selected_frame.clone(),
        request_id: "selected-acp".into(),
        message: "Read local data".into(),
        resume: false,
        resume_after: None,
        attachments: vec![],
        references: vec![wisp_dto::ComposerReferenceArg::Workflow {
            id: workflow.clone(),
        }],
        acp_agent_id: None,
    };
    server
        .0
        .store
        .accept_server_turn(
            &selected_frame,
            &selected_request.request_id,
            &serde_json::to_string(&selected_request).unwrap(),
        )
        .await
        .unwrap();
    let root = server.project_root(PROJECT).await.unwrap();
    let selected_tool = crate::workflows::selected_tool(&server, PROJECT, &root, &selected_frame);
    let selected = selected_tool
        .run(
            &json!({"workflow_id":workflow,"revision":selected_template.revision()}),
            &SelectedEnv {
                root: root.into(),
                frame: selected_frame.clone(),
            },
        )
        .await;
    assert!(selected.success, "{}", selected.content);
    assert_eq!(
        serde_json::from_str::<Value>(&selected.content).unwrap()["status"],
        "running"
    );
    let selected_done = finished(&server, &selected_frame, "succeeded").await;
    assert_eq!(selected_done.tasks[0].summary.as_deref(), Some("from ACP"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    // Program changes invalidate both the draft and the launch binding.
    let old = server.draft_workflow(PROJECT, &workflow).await.unwrap();
    let mut changed = agent_config.clone();
    changed.args.push("changed".into());
    server.save_acp_agent(changed).await.unwrap();
    assert!(server
        .approve_delegated_batch(&old.session, &old.batch)
        .await
        .unwrap_err()
        .to_string()
        .contains("draft it again"));
    server.save_acp_agent(agent_config.clone()).await.unwrap();

    // A queued task rechecks the binding at launch, after approval too.
    let mut queued_template = template("Queued ACP", "wait-for-release", None);
    let mut second = queued_template.tasks[0].clone();
    second.title = "Second".into();
    second.instructions = "Read local data".into();
    second.after = vec![0];
    queued_template.tasks.push(second);
    let saved = server.save_workflow(queued_template).await.unwrap();
    let queued = server
        .draft_workflow(PROJECT, &saved.last().unwrap().id)
        .await
        .unwrap();
    server
        .approve_delegated_batch(&queued.session, &queued.batch)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let rows = server
                .delegated_batches(PROJECT, &queued.session)
                .await
                .unwrap();
            if let Some(child) = &rows[0].tasks[0].conversation {
                if server.session(child).acp.lock().await.is_some() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let mut changed = agent_config.clone();
    changed.args.push("changed-after-approval".into());
    server.save_acp_agent(changed).await.unwrap();
    std::fs::write(temp.path().join("retry-marker.release"), "go").unwrap();
    let refused = finished(&server, &queued.session, "failed").await;
    assert_eq!(refused.tasks[0].status, "succeeded");
    assert!(refused.tasks[1]
        .error
        .as_deref()
        .unwrap()
        .contains("changed since approval"));
    server.save_acp_agent(agent_config.clone()).await.unwrap();

    let saved = server
        .save_workflow(template("Retry ACP", "fail-until-retry", None))
        .await
        .unwrap();
    let retry = server
        .draft_workflow(PROJECT, &saved.last().unwrap().id)
        .await
        .unwrap();
    server
        .approve_delegated_batch(&retry.session, &retry.batch)
        .await
        .unwrap();
    let failed = finished(&server, &retry.session, "failed").await;
    server
        .retry_delegated_batch(&retry.session, &retry.batch, &Default::default())
        .await
        .unwrap();
    let retried = finished(&server, &retry.session, "succeeded").await;
    assert_ne!(retried.tasks[0].conversation, failed.tasks[0].conversation);
    assert_eq!(
        server
            .0
            .store
            .list_agent_workflow_attempts(&retry.batch)
            .await
            .unwrap()
            .len(),
        2
    );

    // Exercise the task deadline separately from the root deadline. With one
    // one-second task both deadlines race; root expiry intentionally cancels
    // the whole workflow (covered by the shared scheduler tests).
    let mut timeout_template = template("ACP timeout", "wait-for-stop", Some(1));
    let mut dependent = timeout_template.tasks[0].clone();
    dependent.title = "After timeout".into();
    dependent.after = vec![0];
    dependent.agent.timeout_secs = None;
    timeout_template.tasks.push(dependent);
    let saved = server.save_workflow(timeout_template).await.unwrap();
    let timeout = server
        .draft_workflow(PROJECT, &saved.last().unwrap().id)
        .await
        .unwrap();
    server
        .approve_delegated_batch(&timeout.session, &timeout.batch)
        .await
        .unwrap();
    let timed_out = finished(&server, &timeout.session, "failed").await;
    assert_eq!(timed_out.tasks[1].status, "blocked");
    assert!(
        timed_out.tasks[0]
            .error
            .as_deref()
            .unwrap()
            .contains("timed out"),
        "{timed_out:?}"
    );
    assert!(server
        .session(timed_out.tasks[0].conversation.as_ref().unwrap())
        .acp
        .lock()
        .await
        .is_none());

    let saved = server
        .save_workflow(template("ACP cancel", "wait-for-stop", None))
        .await
        .unwrap();
    let stopped = server
        .draft_workflow(PROJECT, &saved.last().unwrap().id)
        .await
        .unwrap();
    server
        .approve_delegated_batch(&stopped.session, &stopped.batch)
        .await
        .unwrap();
    let child = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let rows = server
                .delegated_batches(PROJECT, &stopped.session)
                .await
                .unwrap();
            if let Some(child) = &rows[0].tasks[0].conversation {
                if server.session(child).acp.lock().await.is_some() {
                    break child.clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    server
        .cancel_delegated_batch(&stopped.session, &stopped.batch)
        .await
        .unwrap();
    finished(&server, &stopped.session, "cancelled").await;
    assert!(server.session(&child).acp.lock().await.is_none());
    server.remove_acp_agent(&agent).await.unwrap();
    assert!(server
        .draft_workflow(PROJECT, &workflow)
        .await
        .unwrap_err()
        .to_string()
        .contains("removed"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    server.shutdown().await;
}
