use super::*;
use std::str::FromStr;

#[tokio::test]
async fn global_settings_batch_rolls_back_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("settings.sqlite"))
        .await
        .unwrap();
    store
        .set_global_settings(&[("models", "old"), ("active_model", "chat")])
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER reject_assignment BEFORE UPDATE ON settings WHEN NEW.key = 'active_model' BEGIN SELECT RAISE(ABORT, 'failed assignment'); END")
        .execute(&store.pool).await.unwrap();
    assert!(store
        .set_global_settings(&[("models", "new"), ("active_model", "other")])
        .await
        .is_err());
    assert_eq!(
        store.get_setting("models").await.unwrap().as_deref(),
        Some("old")
    );
    assert_eq!(
        store.get_setting("active_model").await.unwrap().as_deref(),
        Some("chat")
    );
}

fn nested_test_step(
    id: &str,
    workflow_id: &str,
    allow_delegation: bool,
    max_tokens: u64,
) -> AgentWorkflowStep {
    let mut step = AgentWorkflowStep::new(
        id,
        workflow_id,
        0,
        id,
        "temporary",
        "local",
        "bounded test prompt",
    )
    .unwrap();
    step.spec_json = serde_json::json!({"allow_delegation": allow_delegation}).to_string();
    step.budget_json = serde_json::json!({
        "max_tokens": max_tokens,
        "max_tool_calls": 1,
        "max_cost_microunits": 1,
    })
    .to_string();
    step
}

async fn create_running_nested_test_root(
    store: &Store,
    limits: AgentDelegationRootLimits,
    allow_delegation: bool,
    max_tokens: u64,
) -> AgentWorkflowAttempt {
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("root-frame", "p", "OPERON", "m")
        .await
        .unwrap();
    let mut workflow = AgentWorkflow::new("root", "p", "workspace", "Root batch").unwrap();
    workflow.frame_id = Some("root-frame".into());
    workflow.plan_json = serde_json::json!({"schema_version": 2}).to_string();
    workflow.root_limits_json = serde_json::to_string(&limits).unwrap();
    workflow.max_parallel = i64::from(limits.max_parallel);
    let step = nested_test_step("root-step", "root", allow_delegation, max_tokens);
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("root", 1).await.unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    let mut attempt = AgentWorkflowAttempt::queued(
        "root-attempt",
        "root",
        "root-step",
        1,
        "root-request",
        "local",
        "{}",
    )
    .unwrap();
    attempt.allow_delegation = allow_delegation;
    let AgentWorkflowAttemptStart::Started(attempt) = store
        .try_create_started_agent_workflow_attempt(attempt)
        .await
        .unwrap()
    else {
        panic!("root attempt should start");
    };
    assert!(store
        .set_running_agent_workflow_attempt_provenance("root-request", None, "root-child-frame",)
        .await
        .unwrap());
    store
        .get_agent_workflow_attempt(&attempt.id)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn roundtrip() {
    let tmp = std::env::temp_dir().join(format!("wisp_store_test_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store
        .create_frame("f1", "p1", "OPERON", "test-model")
        .await
        .unwrap();
    store
        .append_message("f1", 0, &Message::system("hi"))
        .await
        .unwrap();
    store
        .append_message("f1", 1, &Message::user("hello"))
        .await
        .unwrap();
    let msgs = store.load_messages("f1").await.unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1].content.as_text(), "hello");
    let sequenced = store.load_messages_with_seq("f1").await.unwrap();
    assert_eq!(
        sequenced.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(sequenced[1].1.content.as_text(), "hello");

    // Durability: close every connection and reopen the same file — the
    // writes must come back from disk, not from the live pool's cache.
    store.pool.close().await;
    let store = Store::open(&tmp).await.unwrap();
    let msgs = store.load_messages("f1").await.unwrap();
    assert_eq!(msgs.len(), 2, "messages must survive close + reopen");
    assert_eq!(msgs[0].content.as_text(), "hi");
    assert_eq!(msgs[1].content.as_text(), "hello");

    // list_sessions derives a title from the first user message and skips
    // untitled frames with no user turn. Named unused drafts are covered in
    // `named_draft_is_listable_but_not_resumable`.
    store.create_frame("f2", "p1", "OPERON", "m").await.unwrap();
    store
        .append_message("f2", 0, &Message::system("only system"))
        .await
        .unwrap();
    let sessions = store.list_sessions("p1").await.unwrap();
    assert_eq!(sessions.len(), 1, "f2 has no user turn, must be excluded");
    assert_eq!(sessions[0].0, "f1");
    assert_eq!(sessions[0].1, "hello");
    store
        .rename_session("f1", "p1", "Renamed chat")
        .await
        .unwrap();
    let sessions = store.list_sessions("p1").await.unwrap();
    assert_eq!(sessions[0].1, "Renamed chat");
    store.delete_session("f1", "p1").await.unwrap();
    assert!(store.list_sessions("p1").await.unwrap().is_empty());
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn load_messages_keeps_readable_rows_when_history_is_damaged() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_bad_history_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store
        .create_frame("f1", "p1", "OPERON", "m3")
        .await
        .unwrap();
    store
        .append_message("f1", 0, &Message::user("hello"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO messages(id,frame_id,seq,role,content,tool_calls,ts) VALUES(?,?,?,?,?,?,?)",
    )
    .bind("bad-json")
    .bind("f1")
    .bind(1i64)
    .bind("assistant")
    .bind("not-json")
    .bind("{")
    .bind(1i64)
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO messages(id,frame_id,seq,role,content,ts) VALUES(?,?,?,?,?,?)")
        .bind("bad-seq")
        .bind("f1")
        .bind("oops")
        .bind("user")
        .bind("\"skipped\"")
        .bind(1i64)
        .execute(&store.pool)
        .await
        .unwrap();
    store
        .append_message("f1", 3, &Message::user("still here"))
        .await
        .unwrap();

    let msgs = store.load_messages("f1").await.unwrap();
    assert_eq!(
        msgs.iter()
            .map(|message| message.content.as_text())
            .collect::<Vec<_>>(),
        ["hello", "", "still here"]
    );
    assert_eq!(msgs[1].role, wisp_llm::Role::Assistant);
    assert!(msgs[1].tool_calls.is_empty());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn named_draft_is_listable_but_not_resumable() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_named_draft_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store
        .create_frame("used", "p1", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("used", 0, &Message::user("hello"))
        .await
        .unwrap();

    store
        .create_frame("untitled", "p1", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("untitled", 0, &Message::system("only system"))
        .await
        .unwrap();
    assert_eq!(
        store.list_sessions("p1").await.unwrap().len(),
        1,
        "untitled empty draft stays hidden"
    );
    assert_eq!(
        store.latest_used_session_id("p1").await.unwrap().as_deref(),
        Some("used")
    );

    store
        .create_frame("draft", "p1", "OPERON", "m")
        .await
        .unwrap();
    store
        .rename_session("draft", "p1", "Named draft")
        .await
        .unwrap();
    let sessions = store.list_sessions("p1").await.unwrap();
    assert_eq!(sessions.len(), 2, "named draft joins the used session");
    assert!(sessions
        .iter()
        .any(|row| row.0 == "draft" && row.1 == "Named draft"));
    assert!(sessions.iter().any(|row| row.0 == "used"));

    let projs = store.list_projects().await.unwrap();
    let p1 = projs.iter().find(|p| p.0 == "p1").unwrap();
    assert_eq!(p1.5, 2, "named draft counts; untitled empty does not");

    let found = store
        .search_sessions(None, "named draft", 10, None, None)
        .await
        .unwrap();
    assert_eq!(found.len(), 1, "named draft must be searchable by title");
    assert_eq!(found[0].id, "draft");
    let all = store
        .search_sessions(None, "", 10, None, None)
        .await
        .unwrap();
    assert!(
        all.iter().all(|s| s.id != "untitled"),
        "untitled message-less frame stays unsearchable"
    );

    assert!(
        store
            .list_recent_sessions_detail(10)
            .await
            .unwrap()
            .iter()
            .all(|row| row.id != "draft"),
        "named unused draft is not recent activity"
    );
    assert_eq!(
        store.latest_used_session_id("p1").await.unwrap().as_deref(),
        Some("used"),
        "rename must not steal resume from a used conversation"
    );

    store.delete_session("used", "p1").await.unwrap();
    assert_eq!(
        store.latest_used_session_id("p1").await.unwrap(),
        None,
        "a project that only has a named unused draft has nothing to resume"
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn duplicate_seq_in_a_frame_is_rejected_and_leaves_rows_unchanged() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_store_dupseq_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store.create_frame("f1", "p1", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 0, &Message::user("first"))
        .await
        .unwrap();

    // The schema enforces UNIQUE(frame_id, seq): a second append with the
    // same explicit seq must error instead of silently replacing the row.
    let err = store
        .append_message("f1", 0, &Message::user("imposter"))
        .await
        .expect_err("duplicate (frame_id, seq) must be rejected");
    assert!(
        err.to_string().to_ascii_lowercase().contains("unique"),
        "unexpected error: {err}"
    );

    let msgs = store.load_messages_with_seq("f1").await.unwrap();
    assert_eq!(msgs.len(), 1, "the failed insert must not add a row");
    assert_eq!(msgs[0].0, 0);
    assert_eq!(msgs[0].1.content.as_text(), "first");

    // The same seq in a different frame is fine — uniqueness is per frame.
    store.create_frame("f2", "p1", "OPERON", "m").await.unwrap();
    store
        .append_message("f2", 0, &Message::user("other frame"))
        .await
        .unwrap();

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn concurrent_writers_on_two_pools_all_land() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_concurrent_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store_a = Store::open(&tmp).await.unwrap();
    let store_b = Store::open(&tmp).await.unwrap();
    store_a.create_project("p1", "proj", "").await.unwrap();
    store_a
        .create_frame("fa", "p1", "OPERON", "m")
        .await
        .unwrap();
    store_a
        .create_frame("fb", "p1", "OPERON", "m")
        .await
        .unwrap();

    // Two independent pools on the same file, interleaving writes to
    // different frames — exercises WAL + busy_timeout instead of failing
    // with SQLITE_BUSY.
    const PER_WRITER: i64 = 20;
    let writer = |store: Store, frame: &'static str| async move {
        for seq in 0..PER_WRITER {
            store
                .append_message(frame, seq, &Message::user(format!("{frame} {seq}")))
                .await?;
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    };
    let task_a = tokio::spawn(writer(store_a.clone(), "fa"));
    let task_b = tokio::spawn(writer(store_b.clone(), "fb"));
    task_a.await.unwrap().unwrap();
    task_b.await.unwrap().unwrap();

    for (store, frame) in [(&store_a, "fb"), (&store_b, "fa")] {
        let msgs = store.load_messages_with_seq(frame).await.unwrap();
        assert_eq!(
            msgs.len(),
            PER_WRITER as usize,
            "every {frame} append must land"
        );
        assert_eq!(
            msgs.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            (0..PER_WRITER).collect::<Vec<_>>()
        );
    }

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn replace_and_load_system_message() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_sysprompt_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store.create_frame("f1", "p1", "OPERON", "m").await.unwrap();
    store.create_frame("f2", "p1", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::system("old prompt"))
        .await
        .unwrap();
    store
        .append_message("f1", 2, &Message::user("hello"))
        .await
        .unwrap();
    // f2 has no system message.
    store
        .append_message("f2", 1, &Message::user("no system"))
        .await
        .unwrap();

    let map = store
        .load_system_messages(&["f1".into(), "f2".into(), "missing".into()])
        .await
        .unwrap();
    assert_eq!(map.len(), 1, "only f1 has a system message: {map:?}");
    let content: wisp_llm::Content = serde_json::from_str(&map["f1"]).unwrap();
    assert_eq!(content.as_text(), "old prompt");

    assert!(store
        .replace_system_message("f1", &Message::system("new prompt"))
        .await
        .unwrap());
    let msgs = store.load_messages("f1").await.unwrap();
    assert_eq!(msgs[0].content.as_text(), "new prompt");
    assert_eq!(
        msgs[1].content.as_text(),
        "hello",
        "other messages untouched"
    );
    assert!(
        !store
            .replace_system_message("f2", &Message::system("nope"))
            .await
            .unwrap(),
        "frames without a system message report false"
    );
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn token_usage_folds_usage_events_into_root_sessions() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_token_usage_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("p", "Workspace A", "/workspace/a")
        .await
        .unwrap();
    store
        .create_project("p2", "Workspace B", "/workspace/b")
        .await
        .unwrap();
    store
        .create_project(crate::ASSISTANT_PROJECT_ID, "Assistant", "/tmp/assistant")
        .await
        .unwrap();
    store
        .create_frame("root", "p", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("root", 1, &Message::user("hello usage"))
        .await
        .unwrap();
    store
        .create_child_frame("child", "root", "p", "Sub", "m")
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    let usage = |input: i64, output: i64, model: &str| {
        format!(
            "{{\"kind\":\"Usage\",\"frame_id\":\"x\",\"round\":1,\"model\":\"{model}\",\"created_at\":{now},\"input\":{input},\"output\":{output},\"reasoning\":1,\"cached\":2,\"ctx_tokens\":0,\"max_context\":0}}"
        )
    };
    store
        .append_session_ui_event("root", 1, &usage(100, 10, "model-a"))
        .await
        .unwrap();
    store
        .append_session_ui_event(
            "root",
            2,
            "{\"kind\":\"Text\",\"frame_id\":\"root\",\"delta\":\"hi\"}",
        )
        .await
        .unwrap();
    store
        .append_session_ui_event("child", 1, &usage(50, 5, "model-b"))
        .await
        .unwrap();
    store
        .create_frame("second", "p", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("second", 1, &Message::user("second session"))
        .await
        .unwrap();
    store
        .append_session_ui_event("second", 1, &usage(25, 3, "model-a"))
        .await
        .unwrap();
    store
        .create_frame("other", "p2", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("other", 1, &Message::user("other workspace"))
        .await
        .unwrap();
    store
        .append_session_ui_event("other", 1, &usage(30, 4, "model-b"))
        .await
        .unwrap();
    store
        .create_frame("assistant", crate::ASSISTANT_PROJECT_ID, "OPERON", "m")
        .await
        .unwrap();
    store
        .append_session_ui_event("assistant", 1, &usage(999, 999, "assistant-model"))
        .await
        .unwrap();
    let tool_call = |name: &str, preview: &str| {
        format!(
            "{{\"kind\":\"ToolCall\",\"frame_id\":\"x\",\"name\":\"{name}\",\"preview\":\"{preview}\"}}"
        )
    };
    store
        .append_session_ui_event("root", 3, &tool_call("use_skill", "bear-support"))
        .await
        .unwrap();
    store
        .append_session_ui_event("root", 4, &tool_call("use_skill", "bear-support"))
        .await
        .unwrap();
    store
        .append_session_ui_event("root", 5, &tool_call("use_skill", "bear-map"))
        .await
        .unwrap();
    store
        .append_session_ui_event(
            "root",
            6,
            &tool_call(
                "use_skill",
                "Skipped because 'ask_user' ended the turn before this call. Wait for the user's next message.",
            ),
        )
        .await
        .unwrap();
    store
        .append_session_ui_event("child", 2, &tool_call("mcp:pubmed_search", "query"))
        .await
        .unwrap();
    store
        .append_session_ui_event("other", 2, &tool_call("mcp:pubmed_search", "query"))
        .await
        .unwrap();
    store
        .append_session_ui_event("other", 3, &tool_call("mcp:web_fetch", "url"))
        .await
        .unwrap();
    store
        .append_session_ui_event("other", 4, &tool_call("shell", "ls"))
        .await
        .unwrap();
    store
        .append_session_ui_event("assistant", 2, &tool_call("use_skill", "assistant-skill"))
        .await
        .unwrap();
    // A session with no usage events must not appear at all.
    store
        .create_frame("quiet", "p", "OPERON", "m")
        .await
        .unwrap();

    let workspaces = store.token_usage_by_project().await.unwrap();
    assert_eq!(workspaces.len(), 2, "assistant usage stays out of Settings");
    let workspace = workspaces
        .iter()
        .find(|workspace| workspace.project_id == "p")
        .unwrap();
    assert_eq!(workspace.name, "Workspace A");
    assert_eq!(workspace.workspace_dir, "/workspace/a");
    assert_eq!(workspace.session_count, 2);
    assert_eq!(
        (
            workspace.input,
            workspace.output,
            workspace.reasoning,
            workspace.cached,
        ),
        (175, 18, 3, 6)
    );

    let first_page = store.token_usage_by_session("p", 0, 1).await.unwrap();
    let second_page = store.token_usage_by_session("p", 1, 1).await.unwrap();
    assert_eq!(first_page.total, 2);
    assert_eq!(first_page.items.len(), 1);
    assert_eq!(second_page.items.len(), 1);
    assert_ne!(first_page.items[0].id, second_page.items[0].id);
    let full_page = store.token_usage_by_session("p", 0, 20).await.unwrap();
    let row = full_page.items.iter().find(|row| row.id == "root").unwrap();
    assert_eq!(row.id, "root");
    assert_eq!(row.title, "hello usage");
    assert_eq!(
        (row.input, row.output, row.reasoning, row.cached),
        (150, 15, 2, 4)
    );

    let models = store.token_usage_by_model().await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(
        models
            .iter()
            .find(|model| model.model == "model-a")
            .unwrap()
            .tokens,
        138
    );
    assert_eq!(
        models
            .iter()
            .find(|model| model.model == "model-b")
            .unwrap()
            .tokens,
        89
    );
    assert_eq!(
        store
            .token_usage_activity()
            .await
            .unwrap()
            .iter()
            .map(|day| day.tokens)
            .sum::<i64>(),
        227
    );

    let tools = store.tool_call_usage_ranking().await.unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|row| (row.kind.as_str(), row.name.as_str(), row.calls))
            .collect::<Vec<_>>(),
        vec![
            ("mcp", "pubmed_search", 2),
            ("skill", "bear-support", 2),
            ("mcp", "web_fetch", 1),
            ("skill", "bear-map", 1),
        ]
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn subagent_conversations_stay_listed_and_remember_their_parent() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_subagent_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["parent", "sub"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user("hello"))
            .await
            .unwrap();
    }
    assert_eq!(store.session_dispatched_from("sub").await.unwrap(), None);
    store
        .set_session_dispatched_from("sub", "parent")
        .await
        .unwrap();
    assert_eq!(
        store
            .session_dispatched_from("sub")
            .await
            .unwrap()
            .as_deref(),
        Some("parent")
    );
    assert_eq!(
        store.list_dispatched_sessions("p").await.unwrap(),
        std::collections::HashMap::from([("sub".to_string(), "parent".to_string())])
    );
    // Unlike a delegated child frame, a subagent is a conversation of its own.
    assert_eq!(store.list_sessions("p").await.unwrap().len(), 2);
    drop(store);
    // Reopening re-runs the idempotent migrations and keeps the link.
    let store = Store::open(&tmp).await.unwrap();
    assert_eq!(
        store
            .session_dispatched_from("sub")
            .await
            .unwrap()
            .as_deref(),
        Some("parent")
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn subagents_inherit_folders_and_move_with_the_persisted_family() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("subagent-folders.sqlite");
    let store = Store::open(&path).await.unwrap();
    for project in ["p", "other"] {
        store.create_project(project, project, "").await.unwrap();
    }
    for folder in ["a", "b"] {
        store.create_folder(folder, "p", folder).await.unwrap();
    }
    for (id, project) in [
        ("parent", "p"),
        ("sub", "p"),
        ("branch", "p"),
        ("unrelated", "p"),
        ("foreign", "other"),
    ] {
        store
            .create_frame(id, project, "OPERON", "m")
            .await
            .unwrap();
        store.rename_session(id, project, id).await.unwrap();
    }
    store
        .move_session_to_folder("parent", "p", Some("a"))
        .await
        .unwrap();
    store
        .set_session_dispatched_from("sub", "parent")
        .await
        .unwrap();
    assert_eq!(
        store
            .list_sessions("p")
            .await
            .unwrap()
            .iter()
            .find(|s| s.0 == "sub")
            .unwrap()
            .3
            .as_deref(),
        Some("a")
    );
    store
        .set_session_branched_from("branch", "sub")
        .await
        .unwrap();
    store
        .set_session_dispatched_from("foreign", "parent")
        .await
        .unwrap();
    store.set_session_pinned("sub", "p", true).await.unwrap();
    for folder in [Some("b"), None, Some("a")] {
        store
            .move_session_to_folder("parent", "p", folder)
            .await
            .unwrap();
        let reopened = Store::open(&path).await.unwrap();
        for row in reopened.list_sessions("p").await.unwrap() {
            assert_eq!(
                row.3.as_deref(),
                if row.0 == "unrelated" { None } else { folder },
                "{}",
                row.0
            );
        }
        assert!(reopened.list_sessions("other").await.unwrap()[0]
            .3
            .is_none());
        reopened.pool.close().await;
    }
    store.pool.close().await;
}

#[tokio::test]
async fn child_agent_frames_stay_out_of_top_level_session_history() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_child_frames_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("root", "p", "OPERON", "model")
        .await
        .unwrap();
    store
        .append_message("root", 1, &Message::user("Parent conversation"))
        .await
        .unwrap();
    store
        .create_child_frame("child", "root", "p", "Research Agent", "model")
        .await
        .unwrap();
    store
        .append_message("child", 1, &Message::user("Delegated task"))
        .await
        .unwrap();
    store
        .create_child_frame("grandchild", "child", "p", "Nested Agent", "model")
        .await
        .unwrap();

    let lineage: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id,parent_frame_id,root_frame_id FROM frames \
         WHERE id IN ('child','grandchild') ORDER BY id",
    )
    .fetch_all(&store.pool)
    .await
    .unwrap();
    assert_eq!(
        lineage,
        vec![
            ("child".into(), "root".into(), "root".into()),
            ("grandchild".into(), "child".into(), "root".into()),
        ]
    );
    assert_eq!(
        store
            .list_sessions("p")
            .await
            .unwrap()
            .into_iter()
            .map(|session| session.0)
            .collect::<Vec<_>>(),
        ["root"]
    );

    store.delete_session("root", "p").await.unwrap();
    assert!(store.frame_project_id("child").await.unwrap().is_none());
    assert!(store
        .frame_project_id("grandchild")
        .await
        .unwrap()
        .is_none());
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn frame_models_are_session_scoped() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_frame_models_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("first", "p", "OPERON", "m1")
        .await
        .unwrap();
    store
        .create_frame("second", "p", "OPERON", "m1")
        .await
        .unwrap();

    store.set_frame_model("first", "p", "m2").await.unwrap();

    assert_eq!(
        store.frame_model("first").await.unwrap().as_deref(),
        Some("m2")
    );
    assert_eq!(
        store.frame_model("second").await.unwrap().as_deref(),
        Some("m1")
    );
    assert!(store.set_frame_model("first", "other", "m3").await.is_err());
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn last_turn_outcome_is_the_latest_turn_end_of_that_frame() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_turn_outcome_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for frame in ["first", "second"] {
        store.create_frame(frame, "p", "OPERON", "").await.unwrap();
    }
    let event = |kind: &str| format!(r#"{{"kind":"{kind}","frame_id":"first"}}"#);
    assert_eq!(store.last_turn_outcome("first").await.unwrap(), None);

    for (seq, kind) in [(1, "User"), (2, "Done"), (3, "User"), (4, "Error")] {
        store
            .append_session_ui_event("first", seq, &event(kind))
            .await
            .unwrap();
    }
    // Events after the turn end, such as usage, do not hide it.
    store
        .append_session_ui_event("first", 5, &event("Usage"))
        .await
        .unwrap();
    store
        .append_session_ui_event("second", 1, &event("Done"))
        .await
        .unwrap();
    assert_eq!(
        store.last_turn_outcome("first").await.unwrap().as_deref(),
        Some("Error")
    );
    assert_eq!(
        store.last_turn_outcome("second").await.unwrap().as_deref(),
        Some("Done")
    );
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn frame_subagent_model_is_session_scoped_and_distinguishes_follow_from_default() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_frame_subagent_model_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("first", "p", "OPERON", "m1")
        .await
        .unwrap();
    store
        .create_frame("second", "p", "OPERON", "m1")
        .await
        .unwrap();

    assert_eq!(store.frame_subagent_model("first").await.unwrap(), None);
    store
        .set_frame_subagent_model("first", "p", Some("cheap"))
        .await
        .unwrap();
    assert_eq!(
        store.frame_subagent_model("first").await.unwrap(),
        Some("cheap".into())
    );
    assert_eq!(store.frame_subagent_model("second").await.unwrap(), None);

    // "" is an explicit "follow this conversation", distinct from NULL.
    store
        .set_frame_subagent_model("first", "p", Some(""))
        .await
        .unwrap();
    assert_eq!(
        store.frame_subagent_model("first").await.unwrap(),
        Some(String::new())
    );
    store
        .set_frame_subagent_model("first", "p", None)
        .await
        .unwrap();
    assert_eq!(store.frame_subagent_model("first").await.unwrap(), None);
    assert!(store
        .set_frame_subagent_model("missing", "p", Some("cheap"))
        .await
        .is_err());
    drop(store);
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn frame_reasoning_effort_is_session_scoped_and_nullable() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_frame_reasoning_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("first", "p", "OPERON", "m1")
        .await
        .unwrap();
    store
        .create_frame("second", "p", "OPERON", "m1")
        .await
        .unwrap();

    store
        .set_frame_reasoning_effort("first", "p", Some("high"))
        .await
        .unwrap();
    store
        .set_frame_service_tier("first", "p", Some("priority"))
        .await
        .unwrap();
    assert_eq!(
        store.frame_reasoning_effort("first").await.unwrap(),
        Some("high".into())
    );
    assert_eq!(store.frame_reasoning_effort("second").await.unwrap(), None);
    assert_eq!(
        store.frame_service_tier("first").await.unwrap(),
        Some("priority".into())
    );
    assert_eq!(store.frame_service_tier("second").await.unwrap(), None);

    sqlx::query("INSERT INTO messages(id,frame_id,seq,role,ts) VALUES('msg','first',1,'user',1)")
        .execute(&store.pool)
        .await
        .unwrap();
    store
        .clone_exploration_frame("first", "exploration", 1, 0)
        .await
        .unwrap();
    assert_eq!(
        store.frame_reasoning_effort("exploration").await.unwrap(),
        Some("high".into()),
        "an exploration branch must preserve the conversation override"
    );
    assert_eq!(
        store.frame_service_tier("exploration").await.unwrap(),
        Some("priority".into()),
        "an exploration branch must preserve the Fast override"
    );

    assert!(store
        .set_frame_reasoning_effort("first", "other", Some("low"))
        .await
        .is_err());

    store
        .set_frame_reasoning_effort("first", "p", Some(""))
        .await
        .unwrap();
    assert_eq!(
        store.frame_reasoning_effort("first").await.unwrap(),
        Some(String::new()),
        "an explicit provider-default override must differ from inheritance"
    );
    store
        .set_frame_reasoning_effort("first", "p", None)
        .await
        .unwrap();
    assert_eq!(store.frame_reasoning_effort("first").await.unwrap(), None);

    store
        .set_frame_service_tier("first", "p", Some(""))
        .await
        .unwrap();
    assert_eq!(
        store.frame_service_tier("first").await.unwrap(),
        Some(String::new()),
        "explicit Fast-off must differ from inheritance"
    );
    store
        .set_frame_service_tier("first", "p", None)
        .await
        .unwrap();
    assert_eq!(store.frame_service_tier("first").await.unwrap(), None);

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_and_steps_roundtrip() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_workflow_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();

    let mut workflow = AgentWorkflow::new("wf", "p", "workspace-1", "review").unwrap();
    assert_eq!(workflow.mode, "manual");
    workflow.description = "Review an implementation with a second agent".into();
    let mut step = AgentWorkflowStep::new(
        "step-1",
        "wf",
        0,
        "reviewer",
        "reviewer",
        "acp",
        "Review {{input}}",
    )
    .unwrap();
    assert!(step.template_id.is_empty());
    step.permissions_json = r#"{"tools":["read_file"]}"#.into();
    store
        .create_agent_workflow_plan(&workflow, &[step.clone()])
        .await
        .unwrap();
    assert_eq!(
        store.list_agent_workflows("p").await.unwrap(),
        vec![workflow.clone()]
    );
    assert_eq!(
        store.list_agent_workflow_steps("wf").await.unwrap(),
        vec![step.clone()]
    );

    assert!(store.delete_agent_workflow("wf").await.unwrap());
    assert!(store.get_agent_workflow("wf").await.unwrap().is_none());
    assert!(store
        .list_agent_workflow_steps("wf")
        .await
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_plan_approval_is_versioned() {
    let tmp = std::env::temp_dir().join(format!("wisp_agent_plan_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    let mut workflow = AgentWorkflow::new("wf", "p", "workspace", "Delegated analysis").unwrap();
    workflow.frame_id = Some("f".into());
    workflow.goal = "Analyze and review the dataset".into();
    workflow.plan_json = r#"{"mode":"manual","max_parallel":2}"#.into();
    let mut step =
        AgentWorkflowStep::new("code", "wf", 0, "code", "coder", "acp", "controlled prompt")
            .unwrap();
    step.spec_json = r#"{"capabilities":["code_run"]}"#.into();
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    assert!(!store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    let approved = store.get_agent_workflow("wf").await.unwrap().unwrap();
    assert_eq!(approved.status, AgentWorkflowStatus::Approved);
    assert_eq!(approved.version, 2);
    assert!(approved.approved_at.is_some());
    assert!(store.delete_agent_workflow("wf").await.unwrap());
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_attempts_persist_cas_lifecycle_and_usage() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_attempt_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let workflow = AgentWorkflow::new("wf", "p", "workspace", "Delegated analysis").unwrap();
    let step = AgentWorkflowStep::new("code", "wf", 0, "code", "coder", "acp", "controlled prompt")
        .unwrap();
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Succeeded,
        )
        .await
        .is_err());

    let mut attempt = AgentWorkflowAttempt::queued(
        "attempt-1",
        "wf",
        "code",
        1,
        "request-1",
        "acp",
        r#"{"input":"data.csv"}"#,
    )
    .unwrap();
    store.create_agent_workflow_attempt(&attempt).await.unwrap();
    assert_eq!(
        store
            .next_agent_workflow_attempt_number("code")
            .await
            .unwrap(),
        2
    );

    attempt.status = AgentWorkflowAttemptStatus::Running;
    attempt.started_at = Some(chrono::Utc::now().timestamp());
    assert!(store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Queued)
        .await
        .unwrap());
    attempt.status = AgentWorkflowAttemptStatus::Succeeded;
    attempt.response_json = Some(r#"{"status":"succeeded"}"#.into());
    attempt.output_json = r#"{"summary":"completed"}"#.into();
    attempt.artifact_ids_json = r#"["artifact-1"]"#.into();
    attempt.evidence_json = r#"[{"kind":"test","summary":"passed"}]"#.into();
    attempt.agent_session_id = Some("agent-session-1".into());
    attempt.child_frame_id = Some("child-frame-1".into());
    attempt.input_tokens = 100;
    attempt.output_tokens = 50;
    attempt.tool_calls = 3;
    attempt.cost_microunits = 25;
    attempt.finished_at = Some(chrono::Utc::now().timestamp());
    assert!(store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    assert!(!store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    let persisted = store
        .get_agent_workflow_attempt("attempt-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.status, AgentWorkflowAttemptStatus::Succeeded);
    assert_eq!(persisted.output_json, attempt.output_json);
    assert_eq!(persisted.artifact_ids_json, attempt.artifact_ids_json);
    assert_eq!(persisted.agent_session_id, attempt.agent_session_id);
    assert_eq!(persisted.tool_calls, 3);

    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Succeeded,
        )
        .await
        .unwrap());
    assert_eq!(
        store.list_agent_workflow_attempts("wf").await.unwrap(),
        vec![persisted]
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn interrupted_agent_workflows_recover_to_failed_terminal_state() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_recovery_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let workflow = AgentWorkflow::new("wf", "p", "workspace", "Delegation").unwrap();
    let step = AgentWorkflowStep::new("step", "wf", 0, "step", "coder", "acp", "prompt").unwrap();
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    let attempt =
        AgentWorkflowAttempt::queued("attempt", "wf", "step", 1, "request", "acp", r#"{}"#)
            .unwrap();
    store.create_agent_workflow_attempt(&attempt).await.unwrap();

    assert_eq!(
        store.recover_interrupted_agent_workflows().await.unwrap(),
        (1, 1)
    );
    let recovered = store
        .get_agent_workflow_attempt("attempt")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.status, AgentWorkflowAttemptStatus::Failed);
    assert!(recovered.error.unwrap().contains("stopped"));
    assert_eq!(
        store
            .get_agent_workflow("wf")
            .await
            .unwrap()
            .unwrap()
            .status,
        AgentWorkflowStatus::Failed
    );
    assert_eq!(
        store.recover_interrupted_agent_workflows().await.unwrap(),
        (0, 0)
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn workflow_run_activity_waits_without_consuming_agent_capacity_and_reconciles() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_workflow_run_activity_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let mut workflow = AgentWorkflow::new("wf", "p", "workspace", "Method search").unwrap();
    workflow.max_parallel = 1;
    workflow.root_limits_json = serde_json::to_string(&AgentDelegationRootLimits {
        max_parallel: 1,
        ..AgentDelegationRootLimits::default()
    })
    .unwrap();
    let mut activity_step = AgentWorkflowStep::new(
        "activity",
        "wf",
        0,
        "activity",
        "run_activity",
        "local",
        "host activity",
    )
    .unwrap();
    activity_step.task_kind = "run_activity".into();
    activity_step.activity_json = serde_json::json!({"activity":"method_search"}).to_string();
    let agent_step =
        AgentWorkflowStep::new("agent", "wf", 1, "agent", "worker", "local", "prompt").unwrap();
    store
        .create_agent_workflow_plan(&workflow, &[activity_step, agent_step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());

    let activity_attempt = AgentWorkflowAttempt::queued(
        "activity-attempt",
        "wf",
        "activity",
        1,
        "activity-request",
        "local",
        "{}",
    )
    .unwrap();
    let activity_attempt = match store
        .try_create_started_agent_workflow_attempt(activity_attempt)
        .await
        .unwrap()
    {
        AgentWorkflowAttemptStart::Started(value) => value,
        other => panic!("activity attempt did not start: {other:?}"),
    };
    let run = RunRecord::new("method-run", "p", "local", "Method search", "method_search");
    let link =
        AgentWorkflowRunActivity::new(&activity_attempt.id, &run.id, "method_search").unwrap();
    store
        .create_agent_workflow_run_activity(&run, &link)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_agent_workflow_attempt(&activity_attempt.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        AgentWorkflowAttemptStatus::WaitingRun
    );

    let agent_attempt = AgentWorkflowAttempt::queued(
        "agent-attempt",
        "wf",
        "agent",
        1,
        "agent-request",
        "local",
        "{}",
    )
    .unwrap();
    assert!(matches!(
        store
            .try_create_started_agent_workflow_attempt(agent_attempt)
            .await
            .unwrap(),
        AgentWorkflowAttemptStart::Started(_)
    ));

    assert!(store
        .activate_run_lifecycle("method-run", RunStatus::Running, "test-owner", 60)
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("method-run", "test-owner", RunStatus::Succeeded, Some(0))
        .await
        .unwrap());
    assert_eq!(
        store
            .reconcile_agent_workflow_run_activity(&activity_attempt.id)
            .await
            .unwrap(),
        Some(AgentWorkflowAttemptStatus::Succeeded)
    );
    assert_eq!(
        store
            .reconcile_agent_workflow_run_activity(&activity_attempt.id)
            .await
            .unwrap(),
        Some(AgentWorkflowAttemptStatus::Succeeded)
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn workflow_root_cancellation_cancels_linked_draft_run() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_workflow_linked_cancel_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let workflow = AgentWorkflow::new("wf", "p", "workspace", "Method search").unwrap();
    let mut activity_step = AgentWorkflowStep::new(
        "activity",
        "wf",
        0,
        "activity",
        "run_activity",
        "local",
        "host activity",
    )
    .unwrap();
    activity_step.task_kind = "run_activity".into();
    activity_step.activity_json = serde_json::json!({"activity":"method_search"}).to_string();
    let descendant =
        AgentWorkflowStep::new("report", "wf", 1, "report", "writer", "local", "report").unwrap();
    store
        .create_agent_workflow_plan(&workflow, &[activity_step, descendant])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    let attempt = AgentWorkflowAttempt::queued(
        "activity-attempt",
        "wf",
        "activity",
        1,
        "activity-request",
        "local",
        "{}",
    )
    .unwrap();
    let attempt = match store
        .try_create_started_agent_workflow_attempt(attempt)
        .await
        .unwrap()
    {
        AgentWorkflowAttemptStart::Started(attempt) => attempt,
        other => panic!("activity attempt did not start: {other:?}"),
    };
    let run = RunRecord::new("method-run", "p", "local", "Method search", "method_search");
    let link = AgentWorkflowRunActivity::new(&attempt.id, &run.id, "method_search").unwrap();
    store
        .create_agent_workflow_run_activity(&run, &link)
        .await
        .unwrap();

    assert_eq!(store.request_agent_workflow_cancel("wf").await.unwrap(), 1);
    assert_eq!(
        store.method_search_run_status("method-run").await.unwrap(),
        Some(RunStatus::Cancelled)
    );
    assert_eq!(
        store
            .reconcile_agent_workflow_run_activity(&attempt.id)
            .await
            .unwrap(),
        Some(AgentWorkflowAttemptStatus::Cancelled)
    );
    assert!(store
        .list_agent_workflow_attempts("wf")
        .await
        .unwrap()
        .iter()
        .all(|attempt| attempt.step_id != "report"));

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn workflow_run_activity_recovery_preserves_valid_link_and_fails_missing_link() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_workflow_run_recovery_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();

    for (workflow_id, with_link) in [("valid", true), ("invalid", false)] {
        let workflow = AgentWorkflow::new(workflow_id, "p", "workspace", "Method search").unwrap();
        let mut step = AgentWorkflowStep::new(
            format!("{workflow_id}-step"),
            workflow_id,
            0,
            "activity",
            "run_activity",
            "local",
            "host activity",
        )
        .unwrap();
        step.task_kind = "run_activity".into();
        step.activity_json = serde_json::json!({"activity":"method_search"}).to_string();
        store
            .create_agent_workflow_plan(&workflow, &[step.clone()])
            .await
            .unwrap();
        assert!(store
            .approve_agent_workflow_plan(workflow_id, 1)
            .await
            .unwrap());
        assert!(store
            .transition_agent_workflow_status(
                workflow_id,
                AgentWorkflowStatus::Approved,
                AgentWorkflowStatus::Running,
            )
            .await
            .unwrap());
        let attempt = AgentWorkflowAttempt::queued(
            format!("{workflow_id}-attempt"),
            workflow_id,
            &step.id,
            1,
            format!("{workflow_id}-request"),
            "local",
            "{}",
        )
        .unwrap();
        let mut attempt = match store
            .try_create_started_agent_workflow_attempt(attempt)
            .await
            .unwrap()
        {
            AgentWorkflowAttemptStart::Started(value) => value,
            other => panic!("activity attempt did not start: {other:?}"),
        };
        if with_link {
            let run = RunRecord::new(
                format!("{workflow_id}-run"),
                "p",
                "local",
                "Method search",
                "method_search",
            );
            let link =
                AgentWorkflowRunActivity::new(&attempt.id, &run.id, "method_search").unwrap();
            store
                .create_agent_workflow_run_activity(&run, &link)
                .await
                .unwrap();
        } else {
            attempt.status = AgentWorkflowAttemptStatus::WaitingRun;
            assert!(store
                .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Running)
                .await
                .unwrap());
        }
    }

    assert_eq!(
        store.recover_interrupted_agent_workflows().await.unwrap(),
        (1, 1)
    );
    assert_eq!(
        store
            .get_agent_workflow("valid")
            .await
            .unwrap()
            .unwrap()
            .status,
        AgentWorkflowStatus::Running
    );
    assert_eq!(
        store
            .get_agent_workflow_attempt("valid-attempt")
            .await
            .unwrap()
            .unwrap()
            .status,
        AgentWorkflowAttemptStatus::WaitingRun
    );
    assert_eq!(
        store
            .get_agent_workflow_attempt("invalid-attempt")
            .await
            .unwrap()
            .unwrap()
            .status,
        AgentWorkflowAttemptStatus::Failed
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn workflow_cancellation_is_retained_but_does_not_cancel_retry() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_agent_cancel_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let workflow = AgentWorkflow::new("wf", "p", "workspace", "Delegation").unwrap();
    let step = AgentWorkflowStep::new("step", "wf", 0, "step", "coder", "acp", "prompt").unwrap();
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    let mut attempt =
        AgentWorkflowAttempt::queued("attempt", "wf", "step", 1, "request", "acp", r#"{}"#)
            .unwrap();
    store.create_agent_workflow_attempt(&attempt).await.unwrap();
    attempt.status = AgentWorkflowAttemptStatus::Running;
    attempt.started_at = Some(chrono::Utc::now().timestamp());
    assert!(store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Queued)
        .await
        .unwrap());
    assert!(store
        .set_running_agent_workflow_attempt_provenance(
            "request",
            Some("agent-session"),
            "child-frame",
        )
        .await
        .unwrap());
    let running = store
        .get_agent_workflow_attempt("attempt")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(running.agent_session_id.as_deref(), Some("agent-session"));
    assert_eq!(running.child_frame_id.as_deref(), Some("child-frame"));

    assert_eq!(store.request_agent_workflow_cancel("wf").await.unwrap(), 1);
    assert!(store.agent_workflow_cancel_requested("wf").await.unwrap());
    attempt.status = AgentWorkflowAttemptStatus::Cancelled;
    attempt.cancel_requested = true;
    attempt.finished_at = Some(chrono::Utc::now().timestamp());
    assert!(store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Cancelled,
        )
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Cancelled,
            AgentWorkflowStatus::Approved,
        )
        .await
        .unwrap());
    assert!(!store.agent_workflow_cancel_requested("wf").await.unwrap());
    assert!(
        store
            .get_agent_workflow_attempt("attempt")
            .await
            .unwrap()
            .unwrap()
            .cancel_requested
    );
    assert_eq!(
        store
            .get_agent_workflow("wf")
            .await
            .unwrap()
            .unwrap()
            .execution_generation,
        1
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn workflow_deadline_starts_at_execution_not_draft_or_approval() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
    store.create_project("p", "Project", "").await.unwrap();
    let mut workflow = AgentWorkflow::new("wf", "p", "workspace", "Delayed approval").unwrap();
    workflow.created_at = chrono::Utc::now().timestamp() - 10_000;
    workflow.root_limits_json = serde_json::to_string(&AgentDelegationRootLimits {
        wall_time_secs: Some(600),
        ..Default::default()
    })
    .unwrap();
    let step = nested_test_step("step", "wf", false, 100);
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    assert!(store.approve_agent_workflow_plan("wf", 1).await.unwrap());
    sqlx::query("UPDATE agent_workflows SET approved_at=1 WHERE id='wf'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store
        .agent_workflow_stop_reason("wf")
        .await
        .unwrap()
        .is_none());
    let before_start = chrono::Utc::now().timestamp();
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running
        )
        .await
        .unwrap());
    let running = store.get_agent_workflow("wf").await.unwrap().unwrap();
    assert!(running.execution_started_at.unwrap() >= before_start);
    assert_eq!(running.created_at, workflow.created_at);
    let attempt =
        AgentWorkflowAttempt::queued("a", "wf", "step", 1, "request", "local", "{}").unwrap();
    assert!(matches!(
        store
            .try_create_started_agent_workflow_attempt(attempt)
            .await
            .unwrap(),
        AgentWorkflowAttemptStart::Started(_)
    ));
    assert!(!store.agent_workflow_cancel_requested("wf").await.unwrap());
}

#[tokio::test]
async fn workflow_retry_refreshes_expired_time_and_spent_budget_without_erasing_history() {
    for revise_budget in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
        let mut first = create_running_nested_test_root(
            &store,
            AgentDelegationRootLimits {
                max_tokens: 100,
                wall_time_secs: Some(600),
                ..Default::default()
            },
            false,
            50,
        )
        .await;
        // Simulate time passing without a sleep or external provider.
        sqlx::query("UPDATE agent_workflows SET execution_started_at=1 WHERE id='root'")
            .execute(&store.pool)
            .await
            .unwrap();
        let reason = store
            .agent_workflow_stop_reason("root")
            .await
            .unwrap()
            .unwrap();
        assert!(reason.contains("timed out after 600 seconds"));
        // A later cancel must not replace the actual timeout cause.
        store.request_agent_workflow_cancel("root").await.unwrap();
        assert_eq!(
            store.agent_workflow_stop_reason("root").await.unwrap(),
            Some(reason)
        );
        first.status = AgentWorkflowAttemptStatus::Cancelled;
        first.cancel_requested = true;
        first.input_tokens = 110;
        first.tool_calls = 18;
        first.finished_at = Some(chrono::Utc::now().timestamp());
        assert!(store
            .update_agent_workflow_attempt(&first, AgentWorkflowAttemptStatus::Running)
            .await
            .unwrap());
        assert!(store
            .transition_agent_workflow_status(
                "root",
                AgentWorkflowStatus::Running,
                AgentWorkflowStatus::Cancelled
            )
            .await
            .unwrap());
        let old = store.get_agent_workflow("root").await.unwrap().unwrap();
        if revise_budget {
            let mut steps = store.list_agent_workflow_steps("root").await.unwrap();
            steps[0].budget_json = serde_json::json!({"max_tokens": 60}).to_string();
            assert!(store
                .replace_agent_workflow_plan_for_retry(&old, &steps, old.status, old.version)
                .await
                .unwrap());
        } else {
            assert!(store
                .transition_agent_workflow_status("root", old.status, AgentWorkflowStatus::Approved)
                .await
                .unwrap());
        }
        let retry = store.get_agent_workflow("root").await.unwrap().unwrap();
        assert_eq!(retry.execution_generation, 1);
        assert_eq!(retry.created_at, old.created_at);
        assert!(retry.execution_started_at.is_none());
        assert!(retry.stop_reason.is_none());
        assert!(!store.agent_workflow_cancel_requested("root").await.unwrap());
        let summary = store
            .agent_workflow_execution_summary("root")
            .await
            .unwrap();
        assert_eq!(summary.usage.tokens, 0);
        assert_eq!(summary.cumulative_usage.tokens, 110);
        assert_eq!(summary.limits.tokens, 100);
        let historical = store
            .get_agent_workflow_attempt(&first.id)
            .await
            .unwrap()
            .unwrap();
        assert!(historical.cancel_requested);
        assert_eq!(historical.status, AgentWorkflowAttemptStatus::Cancelled);
        assert_eq!(historical.input_tokens, first.input_tokens);
        assert_eq!(historical.execution_generation, 0);
        assert!(store
            .transition_agent_workflow_status(
                "root",
                AgentWorkflowStatus::Approved,
                AgentWorkflowStatus::Running
            )
            .await
            .unwrap());
        let second = AgentWorkflowAttempt::queued(
            "second",
            "root",
            "root-step",
            2,
            "request-2",
            "local",
            "{}",
        )
        .unwrap();
        let AgentWorkflowAttemptStart::Started(second) = store
            .try_create_started_agent_workflow_attempt(second)
            .await
            .unwrap()
        else {
            panic!("the old timeout and old token usage must not prevent a retry");
        };
        assert_eq!(second.execution_generation, 1);
        assert!(second.started_at.unwrap() > 1);
    }
}

#[tokio::test]
async fn unlimited_workflow_budgets_admit_work_after_large_usage_and_allow_delegation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
    let mut first = create_running_nested_test_root(
        &store,
        AgentDelegationRootLimits {
            max_depth: 2,
            max_tokens: 0,
            max_tool_calls: 0,
            max_cost_microunits: 0,
            wall_time_secs: None,
            ..Default::default()
        },
        true,
        500_000,
    )
    .await;
    assert!(store
        .agent_workflow_attempt_has_delegation_capacity(&first.id)
        .await
        .unwrap());
    first.status = AgentWorkflowAttemptStatus::Succeeded;
    first.response_json = Some(r#"{"status":"succeeded"}"#.into());
    first.input_tokens = 489_967;
    first.output_tokens = 7_709;
    first.tool_calls = 600;
    first.cost_microunits = 9_000_000;
    assert!(store
        .update_agent_workflow_attempt(&first, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    let mut next = AgentWorkflowAttempt::queued(
        "next",
        "root",
        "root-step",
        2,
        "next-request",
        "local",
        "{}",
    )
    .unwrap();
    next.allow_delegation = true;
    assert!(matches!(
        store
            .try_create_started_agent_workflow_attempt(next)
            .await
            .unwrap(),
        AgentWorkflowAttemptStart::Started(_)
    ));
    let summary = store
        .agent_workflow_execution_summary("root")
        .await
        .unwrap();
    assert_eq!(summary.limits, wisp_dto::AgentWorkflowUsage::default());
    assert_eq!(summary.usage.tokens, 497_676);
    assert_eq!(summary.usage.tool_calls, 600);
    assert_eq!(summary.usage.cost_microunits, 9_000_000);
    assert!(store
        .agent_workflow_stop_reason("root")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn unlimited_root_dimensions_do_not_disable_explicit_finite_dimensions() {
    for dimension in ["tokens", "tools", "cost"] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
        let mut first = create_running_nested_test_root(
            &store,
            AgentDelegationRootLimits {
                max_tokens: if dimension == "tokens" { 100 } else { 0 },
                max_tool_calls: if dimension == "tools" { 2 } else { 0 },
                max_cost_microunits: if dimension == "cost" { 2 } else { 0 },
                ..Default::default()
            },
            false,
            50,
        )
        .await;
        first.status = AgentWorkflowAttemptStatus::Succeeded;
        first.response_json = Some(r#"{"status":"succeeded"}"#.into());
        first.input_tokens = 100;
        first.tool_calls = 2;
        first.cost_microunits = 2;
        assert!(store
            .update_agent_workflow_attempt(&first, AgentWorkflowAttemptStatus::Running)
            .await
            .unwrap());
        let next = AgentWorkflowAttempt::queued(
            "next",
            "root",
            "root-step",
            2,
            "next-request",
            "local",
            "{}",
        )
        .unwrap();
        assert!(
            matches!(
                store
                    .try_create_started_agent_workflow_attempt(next)
                    .await
                    .unwrap(),
                AgentWorkflowAttemptStart::Stopped(_)
            ),
            "{dimension} must still be enforced"
        );
    }
}

#[tokio::test]
async fn workflow_stop_before_first_attempt_is_durable_and_budget_failure_has_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
    let mut first = create_running_nested_test_root(
        &store,
        AgentDelegationRootLimits {
            max_tokens: 100,
            ..Default::default()
        },
        false,
        50,
    )
    .await;
    first.status = AgentWorkflowAttemptStatus::Failed;
    first.error = Some("provider failed after producing output".into());
    first.input_tokens = 90;
    assert!(store
        .update_agent_workflow_attempt(&first, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    let next = AgentWorkflowAttempt::queued(
        "next",
        "root",
        "root-step",
        2,
        "next-request",
        "local",
        "{}",
    )
    .unwrap();
    let AgentWorkflowAttemptStart::Stopped(reason) = store
        .try_create_started_agent_workflow_attempt(next)
        .await
        .unwrap()
    else {
        panic!("same-round usage still enforces the root budget");
    };
    assert!(reason.contains("budget is exhausted"));
    assert_eq!(
        store.agent_workflow_stop_reason("root").await.unwrap(),
        Some(reason)
    );
    assert!(store
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Failed
        )
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Failed,
            AgentWorkflowStatus::Approved
        )
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running
        )
        .await
        .unwrap());
    // No attempts exist yet in the new round, but Cancel must still work.
    assert_eq!(
        store.request_agent_workflow_cancel("root").await.unwrap(),
        1
    );
    assert_eq!(
        store
            .agent_workflow_stop_reason("root")
            .await
            .unwrap()
            .as_deref(),
        Some("Agent workflow was cancelled by the user.")
    );
    let next = AgentWorkflowAttempt::queued(
        "cancelled-next",
        "root",
        "root-step",
        2,
        "cancelled-request",
        "local",
        "{}",
    )
    .unwrap();
    assert!(matches!(
        store
            .try_create_started_agent_workflow_attempt(next)
            .await
            .unwrap(),
        AgentWorkflowAttemptStart::Stopped(_)
    ));
}

#[tokio::test]
async fn workflow_execution_migration_is_idempotent_for_running_and_retried_workflows() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
    create_running_nested_test_root(&store, Default::default(), false, 10).await;
    sqlx::query("UPDATE agent_workflows SET execution_started_at=NULL WHERE id='root'")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE agent_workflow_attempts SET started_at=123 WHERE id='root-attempt'")
        .execute(&store.pool)
        .await
        .unwrap();
    Store::apply_agent_workflow_execution_rounds(&store.pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_agent_workflow("root")
            .await
            .unwrap()
            .unwrap()
            .execution_started_at,
        Some(123)
    );
    sqlx::query("UPDATE agent_workflows SET execution_generation=2,execution_started_at=456 WHERE id='root'").execute(&store.pool).await.unwrap();
    Store::apply_agent_workflow_execution_rounds(&store.pool)
        .await
        .unwrap();
    let workflow = store.get_agent_workflow("root").await.unwrap().unwrap();
    assert_eq!(workflow.execution_generation, 2);
    assert_eq!(workflow.execution_started_at, Some(456));
}

#[tokio::test]
async fn nested_agent_fanout_lineage_survives_restart_and_root_cancel() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_nested_agent_lineage_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    let limits = AgentDelegationRootLimits {
        max_depth: 2,
        max_tasks: 3,
        max_parallel: 2,
        max_tokens: 1_000,
        max_tool_calls: 20,
        max_cost_microunits: 1_000,
        wall_time_secs: Some(300),
    };
    let parent = create_running_nested_test_root(&store, limits.clone(), true, 100).await;

    let mut nested = AgentWorkflow::new("nested", "p", "workspace", "Nested batch").unwrap();
    nested.frame_id = Some("root-child-frame".into());
    nested.root_workflow_id = "root".into();
    nested.parent_attempt_id = Some(parent.id.clone());
    nested.depth = parent.depth;
    nested.root_limits_json = serde_json::to_string(&limits).unwrap();
    nested.max_parallel = 2;
    nested.plan_json = serde_json::json!({"schema_version": 2}).to_string();
    let first = nested_test_step("nested-a", "nested", false, 50);
    let mut second = nested_test_step("nested-b", "nested", false, 50);
    second.position = 1;
    store
        .create_agent_workflow_plan(&nested, &[first, second])
        .await
        .unwrap();
    assert_eq!(
        store
            .list_child_agent_workflow_ids(&parent.id)
            .await
            .unwrap(),
        ["nested"]
    );
    assert!(store
        .approve_agent_workflow_plan("nested", 1)
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "nested",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    assert!(store
        .set_agent_workflow_attempt_delegation_slot_yielded(&parent.id, true)
        .await
        .unwrap());
    for (attempt_id, step_id) in [
        ("nested-attempt-a", "nested-a"),
        ("nested-attempt-b", "nested-b"),
    ] {
        let mut attempt = AgentWorkflowAttempt::queued(
            attempt_id,
            "nested",
            step_id,
            1,
            format!("request-{step_id}"),
            "local",
            "{}",
        )
        .unwrap();
        attempt.root_workflow_id = "root".into();
        attempt.parent_attempt_id = Some(parent.id.clone());
        attempt.depth = 2;
        let AgentWorkflowAttemptStart::Started(started) = store
            .try_create_started_agent_workflow_attempt(attempt)
            .await
            .unwrap()
        else {
            panic!("both nested fan-out attempts should reserve root slots");
        };
        assert_eq!(started.depth, 2);
        assert_eq!(
            started.parent_attempt_id.as_deref(),
            Some(parent.id.as_str())
        );
    }

    assert_eq!(
        store.request_agent_workflow_cancel("nested").await.unwrap(),
        3
    );
    for id in ["root-attempt", "nested-attempt-a", "nested-attempt-b"] {
        assert!(
            store
                .get_agent_workflow_attempt(id)
                .await
                .unwrap()
                .unwrap()
                .cancel_requested
        );
    }
    assert!(store
        .agent_workflow_cancel_requested("nested")
        .await
        .unwrap());

    store.pool.close().await;
    let reopened = Store::open(&tmp).await.unwrap();
    let persisted = reopened
        .get_agent_workflow("nested")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.root_workflow_id, "root");
    assert_eq!(persisted.parent_attempt_id.as_deref(), Some("root-attempt"));
    assert_eq!(persisted.depth, 1);
    let attempt = reopened
        .get_agent_workflow_attempt("nested-attempt-a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(attempt.root_workflow_id, "root");
    assert_eq!(attempt.parent_attempt_id.as_deref(), Some("root-attempt"));
    assert_eq!(attempt.depth, 2);
    assert!(reopened
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Cancelled
        )
        .await
        .unwrap());
    assert!(reopened
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Cancelled,
            AgentWorkflowStatus::Approved
        )
        .await
        .is_err());
    for id in ["root-attempt", "nested-attempt-a", "nested-attempt-b"] {
        let mut attempt = reopened
            .get_agent_workflow_attempt(id)
            .await
            .unwrap()
            .unwrap();
        attempt.status = AgentWorkflowAttemptStatus::Cancelled;
        attempt.delegation_slot_yielded = false;
        attempt.input_tokens = 10_000;
        assert!(reopened
            .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Running)
            .await
            .unwrap());
    }
    assert!(reopened
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Cancelled,
            AgentWorkflowStatus::Approved
        )
        .await
        .unwrap());
    assert!(reopened
        .transition_agent_workflow_status(
            "root",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running
        )
        .await
        .unwrap());
    assert_eq!(
        reopened
            .request_agent_workflow_cancel("nested")
            .await
            .unwrap(),
        0
    );
    assert!(!reopened
        .agent_workflow_cancel_requested("root")
        .await
        .unwrap());
    assert!(reopened
        .agent_workflow_cancel_requested("nested")
        .await
        .unwrap());
    assert!(!reopened
        .agent_workflow_attempt_has_delegation_capacity("root-attempt")
        .await
        .unwrap());
    let mut next = AgentWorkflowAttempt::queued(
        "root-retry",
        "root",
        "root-step",
        2,
        "root-retry-request",
        "local",
        "{}",
    )
    .unwrap();
    next.allow_delegation = true;
    let AgentWorkflowAttemptStart::Started(next) = reopened
        .try_create_started_agent_workflow_attempt(next)
        .await
        .unwrap()
    else {
        panic!("old nested attempts must not consume the retry budget");
    };
    assert!(reopened
        .agent_workflow_attempt_has_delegation_capacity(&next.id)
        .await
        .unwrap());
    reopened
        .set_running_agent_workflow_attempt_provenance(&next.request_id, None, "root-child-frame")
        .await
        .unwrap();
    let mut new_child =
        AgentWorkflow::new("nested-retry", "p", "workspace", "New nested batch").unwrap();
    new_child.frame_id = Some("root-child-frame".into());
    new_child.root_workflow_id = "root".into();
    new_child.parent_attempt_id = Some(next.id);
    new_child.depth = 1;
    new_child.root_limits_json = serde_json::to_string(&limits).unwrap();
    reopened
        .create_agent_workflow_plan(
            &new_child,
            &[nested_test_step(
                "nested-retry-step",
                "nested-retry",
                false,
                50,
            )],
        )
        .await
        .unwrap();
    assert_eq!(
        reopened
            .get_agent_workflow("nested-retry")
            .await
            .unwrap()
            .unwrap()
            .execution_generation,
        1
    );
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn nested_agent_task_and_budget_limits_fail_before_workflow_creation() {
    for (name, limits, root_tokens, child_tokens, expected) in [
        (
            "tasks",
            AgentDelegationRootLimits {
                max_depth: 2,
                max_tasks: 1,
                ..AgentDelegationRootLimits::default()
            },
            10,
            1,
            "task limit",
        ),
        (
            "budget",
            AgentDelegationRootLimits {
                max_depth: 2,
                max_tasks: 2,
                max_tokens: 100,
                ..AgentDelegationRootLimits::default()
            },
            100,
            1,
            "budget",
        ),
    ] {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_nested_agent_{name}_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = Store::open(&tmp).await.unwrap();
        let parent =
            create_running_nested_test_root(&store, limits.clone(), true, root_tokens).await;
        assert!(!store
            .agent_workflow_attempt_has_delegation_capacity(&parent.id)
            .await
            .unwrap());
        let mut nested =
            AgentWorkflow::new("nested", "p", "workspace", "Rejected nested batch").unwrap();
        nested.frame_id = Some("root-child-frame".into());
        nested.root_workflow_id = "root".into();
        nested.parent_attempt_id = Some(parent.id);
        nested.depth = 1;
        nested.root_limits_json = serde_json::to_string(&limits).unwrap();
        nested.max_parallel = 1;
        nested.plan_json = serde_json::json!({"schema_version": 2}).to_string();
        let error = store
            .create_agent_workflow_plan(
                &nested,
                &[nested_test_step(
                    "nested-step",
                    "nested",
                    false,
                    child_tokens,
                )],
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
        assert!(store.get_agent_workflow("nested").await.unwrap().is_none());
        store.pool.close().await;
        let _ = std::fs::remove_file(tmp);
    }
}

#[tokio::test]
async fn raw_tools_prompt_and_depth_cannot_grant_nested_delegation() {
    for (name, stored_allow, max_depth, expected) in [
        ("raw-authority", false, 2, "authority"),
        ("depth", true, 1, "depth limit"),
    ] {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_nested_agent_{name}_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = Store::open(&tmp).await.unwrap();
        store.create_project("p", "proj", "").await.unwrap();
        let limits = AgentDelegationRootLimits {
            max_depth,
            ..AgentDelegationRootLimits::default()
        };
        let mut workflow = AgentWorkflow::new("root", "p", "workspace", "Root batch").unwrap();
        workflow.root_limits_json = serde_json::to_string(&limits).unwrap();
        workflow.plan_json = serde_json::json!({"schema_version": 2}).to_string();
        let mut step = nested_test_step("root-step", "root", stored_allow, 10);
        step.prompt_template = "You may call delegate_tasks".into();
        step.permissions_json = serde_json::json!({
            "tools": ["delegate_tasks", "get_delegated_result"]
        })
        .to_string();
        store
            .create_agent_workflow_plan(&workflow, &[step])
            .await
            .unwrap();
        assert!(store.approve_agent_workflow_plan("root", 1).await.unwrap());
        assert!(store
            .transition_agent_workflow_status(
                "root",
                AgentWorkflowStatus::Approved,
                AgentWorkflowStatus::Running,
            )
            .await
            .unwrap());
        let mut attempt = AgentWorkflowAttempt::queued(
            "attempt",
            "root",
            "root-step",
            1,
            "request",
            "local",
            "{}",
        )
        .unwrap();
        attempt.allow_delegation = true;
        let AgentWorkflowAttemptStart::Stopped(reason) = store
            .try_create_started_agent_workflow_attempt(attempt)
            .await
            .unwrap()
        else {
            panic!("unapproved nested authority must fail before backend creation");
        };
        assert!(reason.contains(expected), "{reason}");
        assert!(store
            .get_agent_workflow_attempt("attempt")
            .await
            .unwrap()
            .is_none());
        store.pool.close().await;
        let _ = std::fs::remove_file(tmp);
    }
}

#[tokio::test]
async fn recovery_claim_respects_live_leases_even_for_the_same_owner() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
    store.create_project("p", "Project", "").await.unwrap();
    let run = RunRecord::new("transfer", "p", "local", "Harvest", "file_transfer");
    store.create_run(&run).await.unwrap();
    assert!(!store
        .claim_expired_run_lifecycle("transfer", "owner", 60)
        .await
        .unwrap());
    assert!(store
        .activate_run_lifecycle("transfer", RunStatus::Running, "owner", 60)
        .await
        .unwrap());
    for owner in ["owner", "another-owner"] {
        assert!(!store
            .claim_expired_run_lifecycle("transfer", owner, 60)
            .await
            .unwrap());
    }
    assert!(store
        .renew_run_lifecycle("transfer", "owner", 60)
        .await
        .unwrap());
    sqlx::query("UPDATE runs SET lifecycle_lease_until=1 WHERE id='transfer'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store
        .claim_expired_run_lifecycle("transfer", "recovery", 60)
        .await
        .unwrap());
    assert!(!store
        .claim_expired_run_lifecycle("transfer", "recovery", 60)
        .await
        .unwrap());
    assert!(!store
        .renew_run_lifecycle("transfer", "owner", 60)
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("transfer", "recovery", RunStatus::Succeeded, Some(0))
        .await
        .unwrap());
    assert!(!store
        .claim_expired_run_lifecycle("transfer", "recovery", 60)
        .await
        .unwrap());
}

#[tokio::test]
async fn last_user_message_session_ignores_later_assistant_activity() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_last_user_session_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("older", "p", "OPERON", "m")
        .await
        .unwrap();
    store
        .create_frame("latest", "p", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("older", 1, &Message::user("first"))
        .await
        .unwrap();
    store
        .append_message("latest", 1, &Message::user("second"))
        .await
        .unwrap();
    store
        .append_message("older", 2, &Message::assistant("finishes later"))
        .await
        .unwrap();

    assert_eq!(
        store.last_user_message_session().await.unwrap(),
        Some(("latest".into(), "p".into()))
    );
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn session_history_and_outline_use_message_times() {
    let tmp = std::env::temp_dir().join(format!("wisp_activity_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_frame("older", "p", "OPERON", "m")
        .await
        .unwrap();
    store
        .create_frame("newer", "p", "OPERON", "m")
        .await
        .unwrap();
    store.set_frame_timestamps("older", 100, 100).await.unwrap();
    store.set_frame_timestamps("newer", 200, 200).await.unwrap();

    let mut older_question = Message::user("older question");
    older_question.ts = 100;
    let mut older_reply = Message::assistant("older reply");
    older_reply.ts = 110;
    let mut newer_question = Message::user("newer question");
    newer_question.ts = 200;
    let mut newer_reply = Message::assistant("newer reply");
    newer_reply.ts = 210;
    let mut resumed_question = Message::user("resumed question");
    resumed_question.ts = 300;
    let mut resumed_reply = Message::assistant("resumed reply");
    resumed_reply.ts = 310;

    store
        .append_message("older", 1, &older_question)
        .await
        .unwrap();
    store
        .append_message("older", 2, &older_reply)
        .await
        .unwrap();
    store
        .append_message("newer", 1, &newer_question)
        .await
        .unwrap();
    store
        .append_message("newer", 2, &newer_reply)
        .await
        .unwrap();
    store
        .append_message("older", 3, &resumed_question)
        .await
        .unwrap();
    store
        .append_message("older", 4, &resumed_reply)
        .await
        .unwrap();

    let sessions = store.list_sessions("p").await.unwrap();
    assert_eq!(
        sessions
            .iter()
            .map(|(id, _, activity_at, ..)| (id.as_str(), *activity_at))
            .collect::<Vec<_>>(),
        [("older", 310), ("newer", 210)]
    );
    assert_eq!(
        store.load_session_user_messages("older").await.unwrap(),
        vec![
            (1, "older question".into(), 100, Some(110)),
            (3, "resumed question".into(), 300, Some(310)),
        ]
    );
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn session_pages_are_stable_when_timestamps_match() {
    let tmp = std::env::temp_dir().join(format!("wisp_pages_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["a", "b", "c"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        let mut message = Message::user(id);
        message.ts = 10;
        store.append_message(id, 1, &message).await.unwrap();
    }

    let first = store.list_sessions_page("p", None, 2).await.unwrap();
    assert_eq!(first.len(), 2);
    let cursor = (first[1].2, first[1].0.as_str());
    let second = store
        .list_sessions_page("p", Some(cursor), 2)
        .await
        .unwrap();
    let ids = first
        .iter()
        .chain(&second)
        .map(|row| row.0.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["c", "b", "a"]);
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn session_title_prefers_the_custom_title_over_the_first_user_turn() {
    let tmp = std::env::temp_dir().join(format!("wisp_title_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    assert_eq!(store.session_title("f").await.unwrap(), None);
    assert_eq!(store.session_title("missing").await.unwrap(), None);

    store
        .append_message("f", 1, &Message::system("sys"))
        .await
        .unwrap();
    store
        .append_message("f", 2, &Message::user("Normalize the count matrix"))
        .await
        .unwrap();
    assert_eq!(
        store.session_title("f").await.unwrap().as_deref(),
        Some("Normalize the count matrix")
    );

    store.rename_session("f", "p", "  QC notes ").await.unwrap();
    assert_eq!(
        store.session_title("f").await.unwrap().as_deref(),
        Some("QC notes")
    );
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn branched_from_survives_listing() {
    let tmp = std::env::temp_dir().join(format!("wisp_branched_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "fork"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user(id))
            .await
            .unwrap();
    }
    store
        .set_session_branched_from("fork", "main")
        .await
        .unwrap();

    let listed = store.list_sessions("p").await.unwrap();
    let source = |id: &str| {
        listed
            .iter()
            .find(|row| row.0 == id)
            .map(|row| row.4.clone())
            .unwrap()
    };
    assert_eq!(source("fork").as_deref(), Some("main"));
    assert_eq!(source("main"), None);

    store.set_session_pinned("fork", "p", true).await.unwrap();
    let pinned = store.list_pinned_sessions("p").await.unwrap();
    assert_eq!(pinned[0].4.as_deref(), Some("main"));
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn moving_session_moves_persisted_branch_subtree() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_move_family_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    for project in ["p", "other-project"] {
        store.create_project(project, project, "").await.unwrap();
    }
    for folder in ["d1", "d2"] {
        store.create_folder(folder, "p", folder).await.unwrap();
    }
    for (id, project, source) in [
        ("main", "p", None),
        ("branch", "p", Some("main")),
        ("nested", "p", Some("branch")),
        ("sibling", "p", Some("main")),
        ("unrelated", "p", None),
        ("foreign", "other-project", Some("main")),
    ] {
        store
            .create_frame(id, project, "OPERON", "m")
            .await
            .unwrap();
        store.rename_session(id, project, id).await.unwrap();
        if let Some(source) = source {
            store.set_session_branched_from(id, source).await.unwrap();
        }
    }
    store
        .set_session_pinned("sibling", "p", true)
        .await
        .unwrap();
    // Moving a branch affects its descendants, but not its parent or siblings.
    store
        .move_session_to_folder("branch", "p", Some("d2"))
        .await
        .unwrap();
    for row in store.list_sessions("p").await.unwrap() {
        let expected = matches!(row.0.as_str(), "branch" | "nested").then_some("d2");
        assert_eq!(row.3.as_deref(), expected, "{}", row.0);
    }
    // Mainline moves reunite all descendants, including previously moved branches.
    for folder in [Some("d1"), Some("d2"), None] {
        store
            .move_session_to_folder("main", "p", folder)
            .await
            .unwrap();
        let reopened = Store::open(&tmp).await.unwrap();
        for row in reopened.list_sessions("p").await.unwrap() {
            let expected = if row.0 == "unrelated" { None } else { folder };
            assert_eq!(row.3.as_deref(), expected, "{}", row.0);
        }
        assert_eq!(
            reopened.list_pinned_sessions("p").await.unwrap()[0]
                .3
                .as_deref(),
            folder
        );
        assert!(reopened.list_sessions("other-project").await.unwrap()[0]
            .3
            .is_none());
        reopened.pool.close().await;
    }
    assert!(store
        .move_session_to_folder("main", "p", Some("missing"))
        .await
        .is_err());
    assert!(store
        .move_session_to_folder("missing", "p", None)
        .await
        .is_err());
    assert!(store
        .move_session_to_folder("main", "other-project", None)
        .await
        .is_err());
    // Malformed legacy cycles must not hang recursive traversal.
    store
        .set_session_branched_from("main", "nested")
        .await
        .unwrap();
    store
        .move_session_to_folder("main", "p", Some("d1"))
        .await
        .unwrap();
    assert_eq!(
        store
            .list_sessions("p")
            .await
            .unwrap()
            .iter()
            .filter(|row| row.3.as_deref() == Some("d1"))
            .count(),
        4
    );
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn conversation_branches_inherit_source_folder_at_creation() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_branch_folder_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_folder("d1", "p", "Research").await.unwrap();
    for (source, folder) in [("grouped", Some("d1")), ("ungrouped", None)] {
        store
            .create_frame(source, "p", "OPERON", "m")
            .await
            .unwrap();
        store.rename_session(source, "p", source).await.unwrap();
        store
            .move_session_to_folder(source, "p", folder)
            .await
            .unwrap();
        for kind in ["before_user", "after_response"] {
            let branch = format!("{source}-{kind}");
            store
                .create_frame(&branch, "p", "OPERON", "m")
                .await
                .unwrap();
            // A branch before the first user message is listed by its title.
            store.rename_session(&branch, "p", &branch).await.unwrap();
            store
                .set_session_branch_point(&branch, source, 0, kind)
                .await
                .unwrap();
        }
    }

    store.pool.close().await;
    let store = Store::open(&tmp).await.unwrap();
    let listed = store.list_sessions("p").await.unwrap();
    assert_eq!(listed.len(), 6);
    for (source, folder) in [("grouped", Some("d1")), ("ungrouped", None)] {
        for kind in ["before_user", "after_response"] {
            let branch = format!("{source}-{kind}");
            let row = listed.iter().find(|row| row.0 == branch).unwrap();
            assert_eq!(row.3.as_deref(), folder, "folder for {branch}");
            assert_eq!(row.4.as_deref(), Some(source));
        }
    }

    store
        .set_session_pinned("grouped-after_response", "p", true)
        .await
        .unwrap();
    let pinned = store.list_pinned_sessions("p").await.unwrap();
    assert_eq!(pinned[0].3.as_deref(), Some("d1"));
    assert_eq!(pinned[0].4.as_deref(), Some("grouped"));

    // Inheritance happens at creation; users can still move a branch separately.
    store
        .move_session_to_folder("grouped-before_user", "p", None)
        .await
        .unwrap();
    let listed = store.list_sessions("p").await.unwrap();
    assert!(listed
        .iter()
        .find(|row| row.0 == "grouped-before_user")
        .unwrap()
        .3
        .is_none());
    assert_eq!(
        listed
            .iter()
            .find(|row| row.0 == "grouped")
            .unwrap()
            .3
            .as_deref(),
        Some("d1")
    );
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn main_session_cannot_be_deleted_until_its_conversation_branches_are_deleted() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_branch_delete_guard_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_project("target", "target", "").await.unwrap();
    for id in ["main", "branch"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user(id))
            .await
            .unwrap();
    }
    store
        .set_session_branch_point("branch", "main", 0, "before_user")
        .await
        .unwrap();

    let error = store.delete_session("main", "p").await.unwrap_err();
    assert!(error.to_string().contains("session_has_branches"));
    let move_error = store
        .move_session_to_project("main", "p", "target", "moved-main")
        .await
        .unwrap_err();
    assert!(move_error.to_string().contains("session_has_branches"));
    assert_eq!(
        store.frame_project_id("main").await.unwrap().as_deref(),
        Some("p")
    );

    store.delete_session("branch", "p").await.unwrap();
    store.delete_session("main", "p").await.unwrap();
    assert!(store.frame_project_id("main").await.unwrap().is_none());

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn a_deleted_conversations_branches_and_subagents_are_listed_or_left_standalone() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("descendants.sqlite"))
        .await
        .unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "branch", "sub", "sub-branch", "unrelated"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user(id))
            .await
            .unwrap();
    }
    store
        .set_session_branch_point("branch", "main", 0, "before_user")
        .await
        .unwrap();
    store
        .set_session_dispatched_from("sub", "main")
        .await
        .unwrap();
    store
        .set_session_branch_point("sub-branch", "sub", 0, "before_user")
        .await
        .unwrap();

    // Deepest first, so each one is deleted before the conversation it hangs from.
    let descendants = store.list_session_descendants("main", "p").await.unwrap();
    assert_eq!(
        descendants,
        vec![
            SessionDescendant {
                id: "sub-branch".into(),
                subagent: false
            },
            SessionDescendant {
                id: "branch".into(),
                subagent: false
            },
            SessionDescendant {
                id: "sub".into(),
                subagent: true
            },
        ]
    );
    assert!(store
        .list_session_descendants("unrelated", "p")
        .await
        .unwrap()
        .is_empty());

    // Kept children stand alone; only direct links to the deleted parent go.
    store.detach_session_children("main", "p").await.unwrap();
    assert_eq!(store.session_branch_state("branch").await.unwrap(), None);
    assert_eq!(store.session_dispatched_from("sub").await.unwrap(), None);
    assert!(store
        .session_has_conversation_branches("sub", "p")
        .await
        .unwrap());
    store.delete_session("main", "p").await.unwrap();
    assert!(store.frame_project_id("main").await.unwrap().is_none());
    assert_eq!(
        store.frame_project_id("branch").await.unwrap().as_deref(),
        Some("p")
    );

    // Deleting a parent never leaves its subagent watch-only for a missing owner.
    store
        .set_session_dispatched_from("unrelated", "branch")
        .await
        .unwrap();
    store.delete_session("branch", "p").await.unwrap();
    assert_eq!(
        store.session_dispatched_from("unrelated").await.unwrap(),
        None
    );
    assert!(store.detach_session_children("branch", "p").await.is_err());
    store.pool.close().await;
}

#[tokio::test]
async fn legacy_branch_lineage_is_not_treated_as_a_mergeable_branch() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_legacy_branch_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "legacy", "new"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user("shared"))
            .await
            .unwrap();
    }
    store
        .set_session_branched_from("legacy", "main")
        .await
        .unwrap();
    store
        .set_session_branch_point("new", "main", 0, "before_user")
        .await
        .unwrap();

    let mergeable = store.list_mergeable_branch_ids("p").await.unwrap();
    assert!(!mergeable.contains("legacy"));
    assert!(mergeable.contains("new"));
    let links = store.list_session_branches("main", "p").await.unwrap();
    assert_eq!(
        links
            .iter()
            .map(|link| link.id.as_str())
            .collect::<Vec<_>>(),
        ["new"]
    );
    assert!(store
        .preview_session_branch_merge("legacy", "p")
        .await
        .is_err());
    // Only a branch with a turn it split after is one that cannot be
    // branched again; a plain copy and its source can be.
    assert!(store.session_is_branch("new").await.unwrap());
    assert!(!store.session_is_branch("legacy").await.unwrap());
    assert!(!store.session_is_branch("main").await.unwrap());
    assert!(!store.session_is_branch("missing").await.unwrap());
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn branch_summary_appends_to_the_current_main_tail_without_reading_or_rewriting_it() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_branch_merge_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "branch"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user("shared question"))
            .await
            .unwrap();
        store
            .append_message(id, 2, &Message::assistant("shared answer"))
            .await
            .unwrap();
    }
    store
        .set_session_branch_point("branch", "main", 0, "after_response")
        .await
        .unwrap();
    store
        .append_message("branch", 3, &Message::user("download the dataset"))
        .await
        .unwrap();
    store
        .append_message("branch", 4, &Message::assistant("saved data/counts.csv"))
        .await
        .unwrap();

    let preview = store
        .preview_session_branch_merge("branch", "p")
        .await
        .unwrap();
    assert_eq!(preview.new_message_count, 2);
    assert_eq!(preview.messages[0].text, "download the dataset");

    // Main is free to advance after the checkpoint and even after the branch
    // summary draft was generated. Main changes are not part of the guard.
    store
        .append_message("main", 3, &Message::user("continue the paper review"))
        .await
        .unwrap();
    store
        .append_message("main", 4, &Message::assistant("review continued"))
        .await
        .unwrap();
    let after_main_advanced = store
        .preview_session_branch_merge("branch", "p")
        .await
        .unwrap();
    assert_eq!(after_main_advanced.guard_hash, preview.guard_hash);

    let merged = store
        .merge_session_branch_summary(
            "branch",
            "p",
            &preview.guard_hash,
            "Dataset downloaded to data/counts.csv.",
        )
        .await
        .unwrap();
    assert_eq!(merged.main_session_id, "main");
    assert_eq!(merged.summary_message_seq, 5);
    let main = store.load_messages("main").await.unwrap();
    assert_eq!(
        main.iter()
            .map(|message| message.content.as_text())
            .collect::<Vec<_>>(),
        [
            "shared question",
            "shared answer",
            "continue the paper review",
            "review continued",
            "Dataset downloaded to data/counts.csv.",
        ]
    );
    let transcript = store
        .load_session_transcript_page("main", None, 20)
        .await
        .unwrap();
    assert_eq!(
        transcript.branch_merges,
        [SessionBranchMergeCard {
            summary_message_seq: 5,
            branch_session_id: "branch".into(),
            branch_title: "shared question".into(),
            checkpoint_user_index: 0,
            checkpoint_kind: "after_response".into(),
            summary: "Dataset downloaded to data/counts.csv.".into(),
        }]
    );
    assert_eq!(store.list_sessions("p").await.unwrap().len(), 2);
    assert_eq!(
        store.session_branch_state("branch").await.unwrap(),
        Some("merged")
    );
    assert!(store.session_branch_frozen("branch").await.unwrap());
    assert!(!store.session_branch_frozen("main").await.unwrap());
    assert!(store
        .preview_session_branch_merge("branch", "p")
        .await
        .is_err());
    assert!(store
        .merge_session_branch_summary(
            "branch",
            "p",
            &preview.guard_hash,
            "A second summary must not replace the first.",
        )
        .await
        .is_err());
    let links = store.list_session_branches("main", "p").await.unwrap();
    assert_eq!(links.len(), 1);
    assert!(links[0].merged);
    assert_eq!(
        links[0].merge_summary.as_deref(),
        Some("Dataset downloaded to data/counts.csv.")
    );

    // Rewinding across the real merge tail revokes it and makes the branch
    // active again. The checkpoint remains valid because the shared turn is
    // still present.
    store.truncate_messages("main", 4).await.unwrap();
    assert_eq!(
        store.session_branch_state("branch").await.unwrap(),
        Some("active")
    );
    assert!(store
        .preview_session_branch_merge("branch", "p")
        .await
        .is_ok());
    assert!(store
        .load_session_transcript_page("main", None, 20)
        .await
        .unwrap()
        .branch_merges
        .is_empty());

    // The artifact-aware turn-undo path must reconcile the same merge tail.
    let preview = store
        .preview_session_branch_merge("branch", "p")
        .await
        .unwrap();
    store
        .merge_session_branch_summary(
            "branch",
            "p",
            &preview.guard_hash,
            "Dataset remains available after review.",
        )
        .await
        .unwrap();
    store.truncate_messages_for_undo("main", 4).await.unwrap();
    assert_eq!(
        store.session_branch_state("branch").await.unwrap(),
        Some("active")
    );
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn rewinding_past_a_branch_checkpoint_keeps_it_as_frozen_history() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_branch_rewind_checkpoint_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "branch"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user("first"))
            .await
            .unwrap();
        store
            .append_message(id, 2, &Message::assistant("answer"))
            .await
            .unwrap();
        store
            .append_message(id, 3, &Message::user("second"))
            .await
            .unwrap();
    }
    store
        .set_session_branch_point("branch", "main", 1, "before_user")
        .await
        .unwrap();
    // An active branch still takes messages, but is a branch all the same.
    assert!(!store.session_branch_frozen("branch").await.unwrap());
    assert!(store.session_is_branch("branch").await.unwrap());

    store.truncate_messages("main", 2).await.unwrap();
    assert_eq!(
        store.session_branch_state("branch").await.unwrap(),
        Some("orphaned")
    );
    assert!(store.session_branch_frozen("branch").await.unwrap());
    assert!(store.session_is_branch("branch").await.unwrap());
    assert!(store
        .list_session_branches("main", "p")
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .preview_session_branch_merge("branch", "p")
        .await
        .is_err());
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn after_response_checkpoint_requires_the_reply_to_survive_rewind() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_branch_rewind_response_checkpoint_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "before", "after"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user("question"))
            .await
            .unwrap();
        store
            .append_message(id, 2, &Message::assistant("answer"))
            .await
            .unwrap();
    }
    store
        .set_session_branch_point("before", "main", 0, "before_user")
        .await
        .unwrap();
    store
        .set_session_branch_point("after", "main", 0, "after_response")
        .await
        .unwrap();

    // Retaining the user preserves a before-user anchor, but an
    // after-response anchor is gone once that turn's reply is removed.
    store.truncate_messages("main", 1).await.unwrap();
    assert_eq!(
        store.session_branch_state("before").await.unwrap(),
        Some("active")
    );
    assert_eq!(
        store.session_branch_state("after").await.unwrap(),
        Some("orphaned")
    );
    assert_eq!(
        store
            .list_session_branches("main", "p")
            .await
            .unwrap()
            .into_iter()
            .map(|branch| branch.id)
            .collect::<Vec<_>>(),
        ["before"]
    );
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn branch_summary_guard_changes_only_when_the_branch_changes() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_branch_merge_guard_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["main", "branch"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user("shared"))
            .await
            .unwrap();
    }
    store
        .set_session_branch_point("branch", "main", 0, "before_user")
        .await
        .unwrap();
    let preview = store
        .preview_session_branch_merge("branch", "p")
        .await
        .unwrap();
    store
        .append_message("branch", 2, &Message::assistant("new branch result"))
        .await
        .unwrap();
    let error = store
        .merge_session_branch_summary("branch", "p", &preview.guard_hash, "stale")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("branch changed"));
    assert_eq!(store.load_messages("main").await.unwrap().len(), 1);
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn existing_database_without_branched_from_column_is_repaired() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_branch_lineage_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("saved conversation"))
        .await
        .unwrap();
    sqlx::query("ALTER TABLE frames DROP COLUMN branched_from")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(SESSION_BRANCH_LINEAGE_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store
        .schema_migrations()
        .await
        .unwrap()
        .contains(&CONTROL_PLANE_MIGRATION.to_string()));
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let sessions = reopened.list_sessions_page("p", None, 100).await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].4.is_none());
    reopened.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn pinned_sessions_are_listed_separately_and_toggle() {
    let tmp = std::env::temp_dir().join(format!("wisp_pinned_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["a", "b", "c"] {
        store.create_frame(id, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(id, 1, &Message::user(id))
            .await
            .unwrap();
    }

    assert!(store.list_pinned_sessions("p").await.unwrap().is_empty());

    store.set_session_pinned("a", "p", true).await.unwrap();
    let pinned = store.list_pinned_sessions("p").await.unwrap();
    assert_eq!(
        pinned.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["a"]
    );
    // The full listing still contains every session, pinned or not.
    assert_eq!(store.list_sessions("p").await.unwrap().len(), 3);

    store.set_session_pinned("a", "p", false).await.unwrap();
    assert!(store.list_pinned_sessions("p").await.unwrap().is_empty());

    // Pinning a missing session is an error, not a silent no-op.
    assert!(store
        .set_session_pinned("missing", "p", true)
        .await
        .is_err());
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn existing_database_without_pinned_column_is_repaired() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_pinned_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("saved conversation"))
        .await
        .unwrap();
    sqlx::query("ALTER TABLE frames DROP COLUMN pinned")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(SESSION_PINNED_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    reopened.set_session_pinned("f", "p", true).await.unwrap();
    assert_eq!(reopened.list_pinned_sessions("p").await.unwrap().len(), 1);
    reopened.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn multi_turn_append() {
    // Mirrors the Tauri wiring: a frame is created once, then messages are
    // appended across turns with incrementing seq; load_messages returns
    // them all in order.
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_multiturn_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    // Turn 1: system + user.
    store
        .append_message("f", 0, &Message::system("sys"))
        .await
        .unwrap();
    store
        .append_message("f", 1, &Message::user("hi"))
        .await
        .unwrap();
    let m1 = store.load_messages("f").await.unwrap();
    assert_eq!(m1.len(), 2);

    // Turn 2: assistant + tool result appended with seq 2,3.
    store
        .append_message("f", 2, &Message::assistant("hello"))
        .await
        .unwrap();
    store
        .append_message("f", 3, &Message::tool("c1", "read", "ok"))
        .await
        .unwrap();
    let m2 = store.load_messages("f").await.unwrap();
    assert_eq!(m2.len(), 4);
    assert_eq!(m2[0].content.as_text(), "sys");
    assert_eq!(m2[3].tool_name.as_deref(), Some("read"));
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn transcript_pages_keep_complete_user_turns_and_matching_events() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_transcript_page_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let messages = [
        Message::system("sys"),
        Message::user("one"),
        Message::assistant("answer one"),
        Message::user("two"),
        Message::assistant("answer two"),
        Message::user("three"),
        Message::assistant("answer three"),
    ];
    for (seq, message) in messages.iter().enumerate() {
        store
            .append_message("f", seq as i64, message)
            .await
            .unwrap();
        store
            .append_session_ui_event(
                "f",
                seq as i64 * 2 + 1,
                &format!(r#"{{"kind":"Text","frame_id":"f","delta":"event {seq}"}}"#),
            )
            .await
            .unwrap();
        store
            .append_session_ui_event(
                "f",
                seq as i64 * 2 + 2,
                &format!(r#"{{"kind":"MessageBoundary","frame_id":"f","seq":{seq}}}"#),
            )
            .await
            .unwrap();
    }
    store
        .upsert_session_review("f", "old-review", 2, "{}")
        .await
        .unwrap();
    store
        .upsert_session_review("f", "new-review", 4, "{}")
        .await
        .unwrap();

    let latest = store
        .load_session_transcript_page("f", None, 2)
        .await
        .unwrap();
    assert_eq!(latest.messages.first().unwrap().0, 3);
    assert_eq!(latest.messages.last().unwrap().0, 6);
    assert_eq!(latest.next_before_seq, Some(3));
    assert_eq!(latest.user_offset, 1);
    assert_eq!(latest.latest_seq, 6);
    assert_eq!(latest.reviews[0].0, 4);
    assert!(latest.ui_events[0].contains(r#""delta":"event 3""#));

    let earlier = store
        .load_session_transcript_page("f", latest.next_before_seq, 2)
        .await
        .unwrap();
    assert_eq!(earlier.messages.first().unwrap().0, 0);
    assert_eq!(earlier.messages.last().unwrap().0, 2);
    assert_eq!(earlier.next_before_seq, None);
    assert_eq!(earlier.user_offset, 0);
    assert_eq!(earlier.reviews[0].0, 2);
    assert!(earlier.ui_events.last().unwrap().contains(r#""seq":2"#));
    let outline = store.load_session_user_messages("f").await.unwrap();
    assert_eq!(
        outline
            .iter()
            .map(|(seq, text, _, _)| (*seq, text.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "one"), (3, "two"), (5, "three"),]
    );
    assert!(outline
        .iter()
        .all(|(_, _, sent_at, response_at)| *sent_at > 0 && response_at.is_some()));
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn outline_keeps_legacy_prefix_and_uses_each_repeated_questions_event_time() {
    let tmp = std::env::temp_dir().join(format!("wisp_outline_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    for (seq, message) in [
        Message::user("legacy"),
        Message::assistant("old answer"),
        Message::user("again"),
        Message::assistant("answer"),
        Message::user("again"),
    ]
    .iter()
    .enumerate()
    {
        store
            .append_message("f", seq as i64 + 1, message)
            .await
            .unwrap();
    }
    for (seq, json) in [
        r#"{"kind":"User","frame_id":"f","text":"again"}"#,
        r#"{"kind":"MessageBoundary","frame_id":"f","seq":3}"#,
        r#"{"kind":"Text","frame_id":"f","delta":"answer"}"#,
        r#"{"kind":"MessageBoundary","frame_id":"f","seq":4}"#,
        r#"{"kind":"User","frame_id":"f","text":"again"}"#,
        r#"{"kind":"MessageBoundary","frame_id":"f","seq":5}"#,
    ]
    .iter()
    .enumerate()
    {
        store
            .append_session_ui_event("f", seq as i64 + 1, json)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE session_ui_events SET created_at=(1000+seq)*1000 WHERE frame_id='f'")
        .execute(&store.pool)
        .await
        .unwrap();
    let outline = store.load_session_outline("f").await.unwrap();
    assert_eq!(
        outline
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>(),
        ["legacy", "again", "again"]
    );
    assert_eq!(outline[1].sent_at, Some(1001));
    assert_eq!(outline[1].response_at, Some(1003));
    assert_eq!(outline[2].sent_at, Some(1005));
    assert_eq!(outline[2].response_at, None);
    let latest = store
        .load_session_transcript_page("f", None, 1)
        .await
        .unwrap();
    assert_eq!(latest.user_offset, 2);
    assert_eq!(latest.event_message_prefix_len, Some(0));
    let full = store
        .load_session_transcript_page("f", None, 20)
        .await
        .unwrap();
    assert_eq!(full.user_offset, 0);
    assert_eq!(full.event_message_prefix_len, Some(2));
}

#[tokio::test]
async fn max_message_seq_uses_max_not_count_when_seqs_have_gaps() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_max_seq_gap_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    assert_eq!(store.max_message_seq("f").await.unwrap(), 0);
    store
        .append_message("f", 1, &Message::user("first"))
        .await
        .unwrap();
    store
        .append_message("f", 3, &Message::assistant("third"))
        .await
        .unwrap();
    assert_eq!(store.message_count("f").await.unwrap(), 2);
    assert_eq!(store.max_message_seq("f").await.unwrap(), 3);
    let page = store
        .load_session_transcript_page("f", None, 20)
        .await
        .unwrap();
    assert_eq!(page.latest_seq, 3);
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn recent_turn_preview_messages_are_turn_and_content_bounded() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_recent_turns_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let mut background = Message::user("background completion");
    background.tool_name = Some(AGENT_WORKFLOW_COMPLETION_TOOL.into());
    let large_tool = Message::tool(
        "call-shell",
        "shell",
        "z".repeat(super::sessions::RECENT_TURN_TOOL_PREVIEW_MAX_CHARS + 500),
    );
    let messages = [
        Message::system("sys"),
        Message::user("one"),
        Message::assistant("answer one"),
        Message::user("two"),
        Message::assistant("answer two"),
        large_tool,
        background,
        Message::user("three"),
        Message::assistant("answer three"),
    ];
    for (seq, message) in messages.iter().enumerate() {
        store
            .append_message("f", seq as i64, message)
            .await
            .unwrap();
    }

    let recent = store
        .load_recent_turn_preview_messages("f", 2)
        .await
        .unwrap();
    assert_eq!(recent.first().unwrap().content.as_text(), "two");
    assert_eq!(recent.last().unwrap().content.as_text(), "answer three");
    assert!(recent
        .iter()
        .any(|message| message.content.as_text() == "background completion"));
    assert!(recent
        .iter()
        .all(|message| message.content.as_text() != "one"));
    let tool = recent
        .iter()
        .find(|message| message.tool_name.as_deref() == Some("shell"))
        .unwrap();
    assert_eq!(
        tool.content.as_text().chars().count(),
        super::sessions::RECENT_TURN_TOOL_PREVIEW_MAX_CHARS
    );
    assert!(recent.iter().all(|message| message.tool_calls.is_empty()));
    assert!(recent.iter().all(|message| message.reasoning.is_none()));

    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn transcript_page_caps_legacy_stdout_before_returning_event_json() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_stdout_replay_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("run it"))
        .await
        .unwrap();
    store
        .append_message("f", 2, &Message::assistant("done"))
        .await
        .unwrap();
    let events = [
        serde_json::json!({"kind":"ToolCall","frame_id":"f","name":"shell","preview":"run"}),
        serde_json::json!({"kind":"Stdout","frame_id":"f","chunk":"a".repeat(40_000)}),
        serde_json::json!({"kind":"Stdout","frame_id":"f","chunk":"b".repeat(40_000)}),
        serde_json::json!({"kind":"Stdout","frame_id":"f","chunk":"c".repeat(40_000)}),
        serde_json::json!({"kind":"ToolResult","frame_id":"f","name":"shell","ok":true,"content":"done","duration_ms":1}),
        serde_json::json!({"kind":"ToolCall","frame_id":"f","name":"shell","preview":"next"}),
        serde_json::json!({"kind":"Stdout","frame_id":"f","chunk":"next"}),
        serde_json::json!({"kind":"MessageBoundary","frame_id":"f","seq":2}),
    ];
    for (seq, event) in events.iter().enumerate() {
        store
            .append_session_ui_event("f", seq as i64 + 1, &event.to_string())
            .await
            .unwrap();
    }

    let page = store
        .load_session_transcript_page("f", None, 1)
        .await
        .unwrap();
    let stdout = page
        .ui_events
        .iter()
        .filter_map(|event| serde_json::from_str::<serde_json::Value>(event).ok())
        .filter(|event| event["kind"] == "Stdout")
        .map(|event| event["chunk"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(stdout.len(), 3, "the fully over-budget chunk is omitted");
    assert_eq!(stdout[0].len(), 40_000);
    assert_eq!(
        stdout[1].len(),
        super::sessions::SESSION_UI_STDOUT_REPLAY_MAX_CHARS - 40_000
    );
    assert_eq!(stdout[2], "next", "a new tool receives a fresh budget");

    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn project_uploads_list_only_uploaded_files_and_match_chat_titles() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_project_uploads_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("p1", "Alpha", "/tmp/alpha")
        .await
        .unwrap();
    store
        .create_project("p2", "Beta", "/tmp/beta")
        .await
        .unwrap();
    for (frame, project, title) in [
        ("f1", "p1", "western blot quantification"),
        ("f2", "p2", "other project"),
    ] {
        store
            .create_frame(frame, project, "OPERON", "m")
            .await
            .unwrap();
        store
            .append_message(frame, 1, &Message::user(title))
            .await
            .unwrap();
    }
    let draft =
        |id: &str, project: &str, frame: &str, name: &str, key: &str| ArtifactVersionDraft {
            version_id: None,
            artifact_id: id.into(),
            project_id: project.into(),
            root_frame_id: frame.into(),
            filename: name.into(),
            content_type: "image/png".into(),
            storage_path: format!("/tmp/x/.wisp/artifacts/sha256/{name}"),
            logical_key: Some(key.into()),
            size_bytes: Some(42),
            checksum: None,
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Reference,
            capture_timing: ArtifactCaptureTiming::Unknown,
        };
    for row in [
        draft(
            "pasted",
            "p1",
            "f1",
            "pasted_image_1.png",
            "path:uploads/pasted_image_1.png",
        ),
        draft(
            "figure",
            "p1",
            "f1",
            "figure.png",
            "path:results/figure.png",
        ),
        draft("elsewhere", "p2", "f2", "beta.png", "path:uploads/beta.png"),
    ] {
        store.save_artifact_version(&row).await.unwrap();
    }
    // Legacy rows without a logical key count when stored under uploads/.
    store
        .save_artifact(
            "legacy",
            "p1",
            "f1",
            "notes.csv",
            "text/csv",
            "/tmp/alpha/uploads/notes.csv",
        )
        .await
        .unwrap();

    let all = store.search_project_uploads("p1", "", 50).await.unwrap();
    let mut ids: Vec<_> = all.iter().map(|a| a.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["legacy", "pasted"]);
    assert!(all.iter().all(|a| a.origin == "upload"));
    let pasted = all.iter().find(|a| a.id == "pasted").unwrap();
    assert_eq!(pasted.session_title, "western blot quantification");
    assert_eq!(
        pasted.logical_path.as_deref(),
        Some("uploads/pasted_image_1.png")
    );
    assert_eq!(pasted.size_bytes, Some(42));

    let by_name = store
        .search_project_uploads("p1", "NOTES", 50)
        .await
        .unwrap();
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].id, "legacy");
    let by_chat = store
        .search_project_uploads("p1", "western blot", 50)
        .await
        .unwrap();
    assert_eq!(by_chat.len(), 2);
    assert!(store
        .search_project_uploads("p1", "beta", 50)
        .await
        .unwrap()
        .is_empty());

    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn global_composer_search_carries_project_and_session_metadata() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_composer_search_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("p1", "Alpha", "/tmp/alpha")
        .await
        .unwrap();
    store
        .create_project("p2", "Beta", "/tmp/beta")
        .await
        .unwrap();
    for (frame, project, title) in [("f1", "p1", "alpha result"), ("f2", "p2", "beta result")] {
        store
            .create_frame(frame, project, "OPERON", "m")
            .await
            .unwrap();
        store
            .append_message(frame, 1, &Message::user(title))
            .await
            .unwrap();
    }
    store
        .save_artifact(
            "a1",
            "p1",
            "f1",
            "alpha.csv",
            "text/csv",
            "/tmp/alpha/uploads/alpha.csv",
        )
        .await
        .unwrap();
    store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: "a2".into(),
            project_id: "p2".into(),
            root_frame_id: "f2".into(),
            filename: "beta.csv".into(),
            content_type: "text/csv".into(),
            storage_path: "/tmp/beta/.wisp/artifacts/sha256/beta.csv".into(),
            logical_key: Some("path:results/beta.csv".into()),
            size_bytes: None,
            checksum: None,
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Reference,
            capture_timing: ArtifactCaptureTiming::Unknown,
        })
        .await
        .unwrap();

    let all = store.search_artifacts(None, "", 20, None).await.unwrap();
    assert_eq!(all.len(), 2);
    let alpha = all.iter().find(|a| a.id == "a1").unwrap();
    assert_eq!(alpha.project_name, "Alpha");
    assert_eq!(alpha.session_title, "alpha result");
    assert_eq!(alpha.origin, "upload");
    assert_eq!(
        store
            .search_artifacts(Some("p1"), "beta", 20, None)
            .await
            .unwrap()
            .len(),
        0
    );
    let beta = store
        .search_artifacts(None, "beta", 20, None)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(beta.id, "a2");
    assert_eq!(beta.logical_path.as_deref(), Some("results/beta.csv"));

    let sessions = store
        .search_sessions(None, "result", 20, None, None)
        .await
        .unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(
        store
            .get_session_reference("f2")
            .await
            .unwrap()
            .unwrap()
            .project_name,
        "Beta"
    );
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn session_search_prefers_current_project_then_title_then_body() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_ranked_session_search_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("current", "Current", "/tmp/current")
        .await
        .unwrap();
    store
        .create_project("other", "Other", "/tmp/other")
        .await
        .unwrap();

    for (frame, project, title, body) in [
        (
            "current-title",
            "current",
            "Needle title",
            "ordinary response",
        ),
        (
            "current-body",
            "current",
            "Body conversation",
            "needle appears in the assistant body",
        ),
        (
            "other-title",
            "other",
            "Needle in another project",
            "ordinary response",
        ),
    ] {
        store
            .create_frame(frame, project, "OPERON", "m")
            .await
            .unwrap();
        store
            .append_message(frame, 1, &Message::user("initial prompt"))
            .await
            .unwrap();
        store
            .append_message(frame, 2, &Message::assistant(body))
            .await
            .unwrap();
        store.rename_session(frame, project, title).await.unwrap();
    }

    let rows = store
        .search_sessions(None, "needle", 10, None, Some("current"))
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        vec!["current-title", "current-body", "other-title"]
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn truncate_messages() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_store_trunc_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("a"))
        .await
        .unwrap();
    store
        .append_message("f", 2, &Message::assistant("b"))
        .await
        .unwrap();
    store
        .append_message("f", 3, &Message::user("c"))
        .await
        .unwrap();
    store.truncate_messages("f", 1).await.unwrap();
    let msgs = store.load_messages("f").await.unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content.as_text(), "a");
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn session_reviews_are_upserted_and_truncated_with_the_transcript() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_review_test_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    // The rewind below cuts at a saved row.
    for (seq, message) in [
        (1, Message::user("a")),
        (2, Message::assistant("b")),
        (3, Message::assistant("c")),
    ] {
        store.append_message("f", seq, &message).await.unwrap();
    }

    store
        .upsert_session_review("f", "review-1", 2, r#"{"summary":"first"}"#)
        .await
        .unwrap();
    store
        .upsert_session_review("f", "review-1", 3, r#"{"summary":"verified"}"#)
        .await
        .unwrap();

    assert_eq!(
        store
            .load_session_transcript_page("f", None, 100)
            .await
            .unwrap()
            .reviews,
        // The same id again replaces the report and moves it.
        vec![(3, r#"{"summary":"verified"}"#.into())]
    );

    store.truncate_messages("f", 1).await.unwrap();
    assert!(store
        .load_session_transcript_page("f", None, 100)
        .await
        .unwrap()
        .reviews
        .is_empty());
}

#[tokio::test]
async fn session_ui_events_keep_insertion_order() {
    let tmp = std::env::temp_dir().join(format!("wisp_ui_events_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    // The rewind below cuts at a saved row.
    for (seq, message) in [(1, Message::user("a")), (2, Message::assistant("b"))] {
        store.append_message("f", seq, &message).await.unwrap();
    }

    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 1);
    let first = r#"{"kind":"MessageBoundary","frame_id":"f","seq":1}"#;
    let second = r#"{"kind":"MessageBoundary","frame_id":"f","seq":2}"#;
    let app_v1 = r#"{"kind":"ToolPresentation","frame_id":"f","payload":{"version":1}}"#;
    let app_v2 = r#"{"kind":"ToolPresentation","frame_id":"f","payload":{"version":2}}"#;
    store.append_session_ui_event("f", 1, first).await.unwrap();
    store.append_session_ui_event("f", 2, second).await.unwrap();
    store.append_session_ui_event("f", 3, app_v1).await.unwrap();
    store.append_session_ui_event("f", 4, app_v2).await.unwrap();
    assert_eq!(
        store.load_session_ui_events("f").await.unwrap(),
        vec![first, second, app_v1, app_v2]
    );
    assert_eq!(
        store
            .load_latest_session_ui_event("f", "ToolPresentation")
            .await
            .unwrap(),
        Some(app_v2.into())
    );
    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 5);
    store.truncate_messages("f", 1).await.unwrap();
    assert_eq!(
        store.load_session_ui_events("f").await.unwrap(),
        vec![first]
    );
}

/// Count write commits on every connection `pool` can hand out, autocommit
/// statements included. Reads never reach the hook, so the count is the
/// number of fsync'd transactions a code path cost.
async fn count_commits(pool: &sqlx::SqlitePool) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let commits = std::sync::Arc::new(AtomicUsize::new(0));
    let mut held = Vec::new();
    for _ in 0..pool.options().get_max_connections() {
        let mut connection = pool.acquire().await.unwrap();
        let counter = commits.clone();
        connection
            .lock_handle()
            .await
            .unwrap()
            .set_commit_hook(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                true
            });
        held.push(connection);
    }
    drop(held);
    commits
}

fn ui_event_json(kind: &str, index: usize) -> String {
    format!(r#"{{"kind":"{kind}","frame_id":"f","seq":{index}}}"#)
}

#[tokio::test]
async fn session_ui_event_batches_keep_order_and_contiguous_seq() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_ui_event_batch_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    let first: Vec<String> = (1..=3)
        .map(|index| ui_event_json("MessageBoundary", index))
        .collect();
    store
        .append_session_ui_events("f", 1, &first)
        .await
        .unwrap();
    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 4);
    // The next batch continues where the previous one stopped, and a
    // single-row append still interleaves with the batch path.
    let second: Vec<String> = (4..=5).map(|index| ui_event_json("Text", index)).collect();
    store
        .append_session_ui_events("f", 4, &second)
        .await
        .unwrap();
    store
        .append_session_ui_event("f", 6, &ui_event_json("Done", 6))
        .await
        .unwrap();

    let mut expected = first.clone();
    expected.extend(second.clone());
    expected.push(ui_event_json("Done", 6));
    assert_eq!(store.load_session_ui_events("f").await.unwrap(), expected);
    let timed = store.load_session_ui_events_timed("f").await.unwrap();
    assert_eq!(
        timed.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (1..=6).collect::<Vec<_>>()
    );
    assert!(timed.iter().all(|event| event.created_at.is_some()));
    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 7);

    // A batch whose second row collides with an existing seq writes nothing
    // at all: the first row is rolled back with it, so the writer's seq
    // stays valid for whatever it retries.
    let blocker = ui_event_json("Usage", 8);
    store
        .append_session_ui_event("f", 8, &blocker)
        .await
        .unwrap();
    let colliding = vec![ui_event_json("Text", 7), ui_event_json("Text", 8)];
    assert!(store
        .append_session_ui_events("f", 7, &colliding)
        .await
        .is_err());
    expected.push(blocker);
    assert_eq!(store.load_session_ui_events("f").await.unwrap(), expected);
    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 9);
    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn session_ui_event_batch_commits_once_on_the_routed_project_store() {
    let root = tempfile::tempdir().unwrap();
    // Only an application store carries the project registry; a project
    // created with decentralized storage lands in its own workspace database.
    let store = Store::open_application(&root.path().join("global.sqlite"))
        .await
        .unwrap();
    store
        .set_setting("decentralized_project_storage", "true")
        .await
        .unwrap();
    let workspace = root.path().join("workspace");
    store
        .create_project("p", "P", workspace.to_str().unwrap())
        .await
        .unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let project = store.route_project("p").await.unwrap().unwrap();
    let project_commits = count_commits(&project.pool).await;

    let events: Vec<String> = (1..=50)
        .map(|index| ui_event_json("MessageBoundary", index))
        .collect();
    store
        .append_session_ui_events("f", 1, &events)
        .await
        .unwrap();
    assert_eq!(
        project_commits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a batch must cost one commit"
    );
    let routed: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM session_ui_events WHERE frame_id='f'")
            .fetch_one(&project.pool)
            .await
            .unwrap();
    let leaked: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM session_ui_events WHERE frame_id='f'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!((routed, leaked), (50, 0));
    assert_eq!(store.load_session_ui_events("f").await.unwrap(), events);

    // The single-row path is what the batch replaces during streaming: the
    // same rows one at a time cost one commit each.
    for index in 51..=53 {
        store
            .append_session_ui_event("f", index as i64, &ui_event_json("Text", index))
            .await
            .unwrap();
    }
    assert_eq!(project_commits.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 54);
    store.pool.close().await;
}

#[tokio::test]
async fn empty_session_ui_event_batch_is_a_no_op() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_ui_event_empty_batch_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let commits = count_commits(&store.pool).await;
    store.append_session_ui_events("f", 1, &[]).await.unwrap();
    // No frame lookup either: an unknown frame is not an error for nothing.
    store
        .append_session_ui_events("missing", 1, &[])
        .await
        .unwrap();
    assert_eq!(commits.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(store.load_session_ui_events("f").await.unwrap().is_empty());
    assert_eq!(store.next_session_ui_event_seq("f").await.unwrap(), 1);
    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn presentation_families_do_not_hide_each_other() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_presentations_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let app =
        r#"{"kind":"ToolPresentation","presentation_kind":"mcp_app","payload":{"name":"Browser"}}"#;
    let swarm = r#"{"kind":"ToolPresentation","presentation_kind":"agent_swarm","payload":{"phase":"completed"}}"#;
    store.append_session_ui_event("f", 1, app).await.unwrap();
    store.append_session_ui_event("f", 2, swarm).await.unwrap();
    assert_eq!(
        store
            .load_latest_session_presentation("f", "mcp_app")
            .await
            .unwrap()
            .as_deref(),
        Some(app)
    );
    assert_eq!(
        store
            .load_latest_session_presentation("f", "agent_swarm")
            .await
            .unwrap()
            .as_deref(),
        Some(swarm)
    );
    assert!(store
        .load_latest_session_presentation("f", "missing")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn session_ui_events_timed_roundtrip() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_ui_events_timed_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    let before = chrono::Utc::now().timestamp_millis();
    store
        .append_session_ui_event("f", 1, r#"{"kind":"User","frame_id":"f","text":"q"}"#)
        .await
        .unwrap();
    store
        .append_session_ui_event("f", 2, r#"{"kind":"Text","frame_id":"f","delta":"a"}"#)
        .await
        .unwrap();
    let after = chrono::Utc::now().timestamp_millis();

    let events = store.load_session_ui_events_timed("f").await.unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[1].seq, 2);
    assert!(events[0].event_json.contains("\"kind\":\"User\""));
    for event in &events {
        let created_at = event.created_at.expect("created_at must be stamped");
        assert!(
            (before..=after).contains(&created_at),
            "created_at {created_at} outside [{before}, {after}]"
        );
    }
    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn session_ui_events_created_at_backfill_is_idempotent() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_ui_events_created_at_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    assert!(
        Store::has_column(&store.pool, "session_ui_events", "created_at")
            .await
            .unwrap()
    );
    // Simulate a pre-upgrade deployment: the table exists without the column
    // and already holds rows. The reply-time index carries the column and is
    // newer than it, so that deployment has neither.
    sqlx::query("DROP INDEX ix_session_ui_events_text")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(SESSION_EVENT_KIND_INDEXES_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE session_ui_events DROP COLUMN created_at")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO session_ui_events(frame_id,seq,event_json) \
         VALUES('f',1,'{\"kind\":\"User\",\"frame_id\":\"f\",\"text\":\"old\"}')",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    assert!(
        Store::has_column(&repaired.pool, "session_ui_events", "created_at")
            .await
            .unwrap()
    );
    let events = repaired.load_session_ui_events_timed("f").await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].created_at, None);
    repaired
        .append_session_ui_event("f", 2, r#"{"kind":"Text","frame_id":"f","delta":"new"}"#)
        .await
        .unwrap();
    let events = repaired.load_session_ui_events_timed("f").await.unwrap();
    assert_eq!(events.len(), 2);
    assert!(events[1].created_at.is_some());
    // Reopening again must not fail or alter the existing rows.
    repaired.pool.close().await;
    let reopened = Store::open(&tmp).await.unwrap();
    let events = reopened.load_session_ui_events_timed("f").await.unwrap();
    assert_eq!(events.len(), 2);
    reopened.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn interrupted_replace_keeps_the_previous_transcript_and_seq_anchored_rows() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_replace_atomic_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("keep me"))
        .await
        .unwrap();
    store
        .append_message("f", 2, &Message::assistant("kept answer"))
        .await
        .unwrap();
    store
        .save_turn_file_undo(
            "f",
            1,
            "src/main.rs",
            true,
            None,
            Some("before"),
            Some("after"),
            true,
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO message_resource_links(\
         id,frame_id,message_seq,ordinal,original_reference,display_name,\
         resource_kind,mime_type,status,created_at) \
         VALUES('l1','f',1,0,'@r.csv','r.csv','file','text/csv','linked',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();

    // Simulate a crash mid-replace: the deletes and half the inserts ran, but
    // the transaction is dropped without commit.
    {
        let mut tx = store.begin_write().await.unwrap();
        Store::replace_message_rows_for_test(
            &mut tx,
            "f",
            &[Message::system("half-written checkpoint")],
        )
        .await
        .unwrap();
    }

    let msgs = store.load_messages("f").await.unwrap();
    assert_eq!(msgs.len(), 2, "old transcript must survive an interruption");
    assert_eq!(msgs[0].content.as_text(), "keep me");
    assert_eq!(msgs[1].content.as_text(), "kept answer");
    assert_eq!(
        store.list_turn_file_undo("f", 1).await.unwrap().len(),
        1,
        "undo rows must survive an interrupted replace"
    );
    assert_eq!(
        store
            .list_message_resource_links("f", 1, None)
            .await
            .unwrap()
            .len(),
        1,
        "resource links must survive an interrupted replace"
    );

    // A committed replace applies wholesale and drops the seq-anchored rows,
    // whose anchors the renumbering invalidated.
    store
        .replace_messages(
            "f",
            &[Message::system("checkpoint"), Message::user("recent tail")],
        )
        .await
        .unwrap();
    let msgs = store.load_messages("f").await.unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].content.as_text(), "checkpoint");
    assert_eq!(msgs[1].content.as_text(), "recent tail");
    assert!(store.list_turn_file_undo("f", 1).await.unwrap().is_empty());
    assert!(store
        .list_message_resource_links("f", 1, None)
        .await
        .unwrap()
        .is_empty());
    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn side_chat_snapshot_survives_compaction_and_stops_at_completed_boundary() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_side_snapshot_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "P", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    let events = [
        r#"{"kind":"User","frame_id":"f","text":"old decision"}"#,
        r#"{"kind":"MessageBoundary","frame_id":"f","seq":1}"#,
        r#"{"kind":"Text","frame_id":"f","delta":"old answer"}"#,
        r#"{"kind":"MessageBoundary","frame_id":"f","seq":2}"#,
        r#"{"kind":"Text","frame_id":"f","delta":"still streaming"}"#,
    ];
    for (index, event) in events.iter().enumerate() {
        store
            .append_session_ui_event("f", index as i64 + 1, event)
            .await
            .unwrap();
    }
    store
        .append_message("f", 1, &Message::user("old decision"))
        .await
        .unwrap();
    let compacted = [
        Message::system("compacted checkpoint"),
        Message::user("recent tail"),
    ];
    store
        .open_context_epoch(
            "f",
            OpenContextEpoch {
                messages: &compacted,
                strategy: "manual",
                kind: "semantic",
                before_tokens: 10,
                after_tokens: 4,
                checkpoint_index: None,
                first_kept_seq: None,
                archive_ref: None,
                ui_event_seq: None,
            },
        )
        .await
        .unwrap();

    let snapshot = store.load_session_ui_event_snapshot("f").await.unwrap();
    assert_eq!(snapshot.through_event_seq, 4);
    assert_eq!(snapshot.events.len(), 4);
    assert!(snapshot.events[0].1.contains("old decision"));
    assert!(snapshot.events[2].1.contains("old answer"));
    assert!(snapshot
        .events
        .iter()
        .all(|(_, event)| !event.contains("still streaming")));
}

#[tokio::test]
async fn project_crud_and_listing() {
    let tmp = std::env::temp_dir().join(format!("wisp_store_proj_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();

    // create + get roundtrips workspace_dir
    store
        .create_project("a", "Alpha", "/tmp/alpha")
        .await
        .unwrap();
    store
        .create_project("b", "Beta", "/tmp/beta")
        .await
        .unwrap();
    assert_eq!(
        store.get_project("a").await.unwrap(),
        Some(("Alpha".into(), "/tmp/alpha".into()))
    );

    // one session under "a" (root frame with a user turn), none under "b"
    store.create_frame("f1", "a", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::user("hi"))
        .await
        .unwrap();

    // one artifact under "a", none under "b"
    store
        .save_artifact("art1", "a", "f1", "r.csv", "text/csv", "/tmp/r.csv")
        .await
        .unwrap();

    let projs = store.list_projects().await.unwrap();
    assert_eq!(projs.len(), 2);
    // ordered by updated_at desc; "b" created last so it sorts first
    assert_eq!(projs[0].0, "b");
    let a = projs.iter().find(|p| p.0 == "a").unwrap();
    assert_eq!(a.5, 1, "project a has one session");
    assert_eq!(a.7, 1, "project a has one artifact");
    let b = projs.iter().find(|p| p.0 == "b").unwrap();
    assert_eq!(b.5, 0, "project b has no sessions");
    assert_eq!(b.7, 0, "project b has no artifacts");

    // recent sessions span projects
    store.create_frame("f2", "b", "OPERON", "m").await.unwrap();
    store
        .append_message("f2", 1, &Message::user("yo"))
        .await
        .unwrap();
    let recent = store.list_recent_sessions(10).await.unwrap();
    assert_eq!(recent.len(), 2);
    assert!(recent
        .iter()
        .any(|(_, pid, title, _)| pid == "a" && title == "hi"));

    // delete removes rows for "a" only, leaves "b"
    store.delete_project("a").await.unwrap();
    assert!(store.get_project("a").await.unwrap().is_none());
    assert!(store.load_messages("f1").await.unwrap().is_empty());
    assert!(store.get_project("b").await.unwrap().is_some());
    assert_eq!(store.load_messages("f2").await.unwrap().len(), 1);

    let _ = std::fs::remove_file(&tmp);
}

async fn count_bound(store: &Store, sql: &str, bind: &str) -> i64 {
    sqlx::query_scalar(sql)
        .bind(bind)
        .fetch_one(&store.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn delete_project_clears_later_child_tables_and_ignores_orphan_schedules() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_delete_project_cascade_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("gone", "Gone", "/tmp/gone")
        .await
        .unwrap();
    store
        .create_project("keep", "Keep", "/tmp/keep")
        .await
        .unwrap();
    store
        .create_frame("gone-main", "gone", "OPERON", "m")
        .await
        .unwrap();
    store
        .create_frame("gone-explore", "gone", "OPERON", "m")
        .await
        .unwrap();
    store
        .create_frame("keep-main", "keep", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("gone-main", 1, &Message::user("seed"))
        .await
        .unwrap();

    let sha = "a".repeat(64);
    store
        .create_workspace_snapshot(&WorkspaceSnapshotRecord {
            id: "gone-snap".into(),
            project_id: "gone".into(),
            manifest_json: "{}".into(),
            manifest_sha256: sha.clone(),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_context_archive(&ContextArchiveRecord {
            id: "gone-archive".into(),
            project_id: "gone".into(),
            frame_id: "gone-main".into(),
            storage_path: ".wisp/history/gone.json".into(),
            checksum: sha.clone(),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_exploration_family(&ExplorationFamily {
            id: "gone-family".into(),
            project_id: "gone".into(),
            root_frame_id: "gone-main".into(),
            mainline_frame_id: "gone-main".into(),
            generation: 0,
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .create_exploration_checkpoint(&ExplorationCheckpoint {
            id: "gone-checkpoint".into(),
            family_id: "gone-family".into(),
            project_id: "gone".into(),
            source_frame_id: "gone-main".into(),
            source_message_seq: 1,
            source_frame_head_seq: 1,
            source_ui_event_seq: 0,
            source_ui_event_head_seq: 0,
            source_family_generation: 0,
            source_state_generation: 0,
            workspace_snapshot_id: "gone-snap".into(),
            context_archive_id: "gone-archive".into(),
            guard_hash: sha.clone(),
            entity_hash: "b".repeat(64),
            isolation_summary_json: "{}".into(),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_exploration(&Exploration {
            id: "gone-explore-id".into(),
            checkpoint_id: "gone-checkpoint".into(),
            frame_id: "gone-explore".into(),
            name: "Alt path".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/gone-explore".into(),
            workspace_backend: "copy".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();
    store
        .record_exploration_baseline_entity(&ExplorationBaselineEntity {
            checkpoint_id: "gone-checkpoint".into(),
            entity_kind: "decision".into(),
            entity_id: "gone-decision".into(),
            version_id: None,
            fingerprint: sha.clone(),
        })
        .await
        .unwrap();
    let version_id = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: Some("gone-version".into()),
            artifact_id: "gone-artifact".into(),
            project_id: "gone".into(),
            root_frame_id: "gone-main".into(),
            filename: "result.txt".into(),
            content_type: "text/plain".into(),
            storage_path: "result.txt".into(),
            logical_key: Some("path:result.txt".into()),
            size_bytes: Some(1),
            checksum: Some(sha.clone()),
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    store
        .record_exploration_baseline_artifact_head(&ExplorationBaselineArtifactHead {
            checkpoint_id: "gone-checkpoint".into(),
            logical_key: "path:result.txt".into(),
            artifact_id: "gone-artifact".into(),
            artifact_version_id: version_id.clone(),
            fingerprint: sha.clone(),
        })
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO exploration_effects(\
           id,exploration_id,effect_kind,recoverability,target_summary,metadata_json,created_at\
         ) VALUES('gone-effect','gone-explore-id','run','local_reversible','local','{}',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    store
        .create_exploration_promotion(&ExplorationPromotion {
            id: "gone-promo".into(),
            exploration_id: "gone-explore-id".into(),
            expected_guard_hash: sha.clone(),
            status: ExplorationPromotionStatus::Prepared,
            diff_json: "{}".into(),
            journal_path: None,
            error: None,
            started_at: 3,
            committed_at: None,
        })
        .await
        .unwrap();
    assert!(store
        .create_project_state_revision(&ProjectStateRevision {
            id: "gone-rev".into(),
            project_id: "gone".into(),
            frame_id: "gone-main".into(),
            turn_index: 0,
            message_seq: 1,
            ui_event_seq: 0,
            parent_revision_id: None,
            workspace_snapshot_id: "gone-snap".into(),
            workspace_manifest_sha256: sha.clone(),
            workspace_delta_json: "[]".into(),
            artifact_heads_json: "[]".into(),
            entities_json: "[]".into(),
            run_ids_json: "[]".into(),
            decision_ids_json: "[]".into(),
            external_effects_json: "[]".into(),
            context_archive_id: "gone-archive".into(),
            state_generation: 0,
            is_full: true,
            created_at: 1,
        })
        .await
        .unwrap());

    let gone_schedule = ScheduleRecord {
        replace_previous_turn: false,
        id: "gone-sched".into(),
        project_id: "gone".into(),
        frame_id: Some("gone-main".into()),
        name: "Daily".into(),
        prompt: "Summarize".into(),
        skill: None,
        interval_secs: 60,
        enabled: true,
        next_run_at: 100,
        last_run_at: None,
        created_at: 1,
        updated_at: 1,
        host: None,
    };
    store.create_schedule(&gone_schedule).await.unwrap();
    store
        .record_schedule_run(&ScheduleRunRecord {
            id: "gone-run".into(),
            schedule_id: "gone-sched".into(),
            frame_id: Some("gone-main".into()),
            status: "fired".into(),
            error: None,
            fired_at: 100,
        })
        .await
        .unwrap();
    store
        .upsert_context_storage_prefs(&ContextStoragePrefs {
            project_id: "gone".into(),
            context_id: "local".into(),
            remote_data_root: "~/data".into(),
            remote_workdir_root: ".wisp-science/runs".into(),
            local_results_dir: "results".into(),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .record_remote_staging(&RemoteStagingEntry {
            id: "gone-staging".into(),
            project_id: "gone".into(),
            context_id: "local".into(),
            run_id: None,
            remote_path: "/tmp/staged".into(),
            source: "transfer".into(),
            checksum: None,
            size_bytes: None,
            created_at: 1,
            removed_at: None,
        })
        .await
        .unwrap();
    let plugin = PluginInstallation {
        plugin_id: "cascade-plugin".into(),
        version: "1.0.0".into(),
        display_name: "Cascade".into(),
        description: String::new(),
        author: String::new(),
        license: "MIT".into(),
        source_uri: "https://example.invalid/plugin.zip".into(),
        install_root: "/plugins/cascade/1.0.0".into(),
        archive_sha256: sha.clone(),
        manifest_json: r#"{"schema":"wisp.plugin.v1"}"#.into(),
        trust_state: "checksum_verified".into(),
        installed_at: 1,
        updated_at: 1,
    };
    store.replace_plugin_installation(&plugin).await.unwrap();
    store
        .set_project_plugin("gone", &plugin.plugin_id, &plugin.version, true, "{}")
        .await
        .unwrap();
    store
        .set_project_plugin("keep", &plugin.plugin_id, &plugin.version, true, "{}")
        .await
        .unwrap();
    store
        .insert_ask_user_request("gone-ask", "gone-main", r#"{"q":"ok?"}"#)
        .await
        .unwrap();
    store
        .record_session_import("gone-import", "gone-main", "/tmp/gone.json")
        .await
        .unwrap();
    store
        .record_codex_import("gone-codex", "gone-main", "/tmp/gone.jsonl")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO session_branch_merges(\
           id,source_frame_id,branch_frame_id,checkpoint_user_index,checkpoint_kind,\
           summary_message_seq,guard_hash,created_at\
         ) VALUES('gone-merge','gone-main','gone-explore',0,'before_user',1,?,1)",
    )
    .bind(&sha)
    .execute(&store.pool)
    .await
    .unwrap();
    store
        .insert_global_memory(&GlobalMemory {
            id: "mem-gone".into(),
            content: "from deleted project".into(),
            source_frame_id: Some("gone-main".into()),
            source_turn_index: Some(0),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .insert_global_memory(&GlobalMemory {
            id: "mem-keep".into(),
            content: "from kept project".into(),
            source_frame_id: Some("keep-main".into()),
            source_turn_index: Some(0),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .create_schedule(&ScheduleRecord {
            replace_previous_turn: false,
            id: "keep-sched".into(),
            project_id: "keep".into(),
            frame_id: Some("keep-main".into()),
            name: "Keep daily".into(),
            prompt: "Keep going".into(),
            skill: None,
            interval_secs: 60,
            enabled: true,
            next_run_at: 100,
            last_run_at: None,
            created_at: 1,
            updated_at: 1,
            host: None,
        })
        .await
        .unwrap();

    assert!(!store.due_schedules(500).await.unwrap().is_empty());
    store.delete_project("gone").await.unwrap();

    for (sql, label) in [
        (
            "SELECT COUNT(*) FROM schedules WHERE project_id=?",
            "schedules",
        ),
        (
            "SELECT COUNT(*) FROM schedule_runs WHERE schedule_id='gone-sched'",
            "schedule_runs",
        ),
        (
            "SELECT COUNT(*) FROM context_storage_prefs WHERE project_id=?",
            "context_storage_prefs",
        ),
        (
            "SELECT COUNT(*) FROM remote_staging WHERE project_id=?",
            "remote_staging",
        ),
        (
            "SELECT COUNT(*) FROM project_state_counters WHERE project_id=?",
            "project_state_counters",
        ),
        (
            "SELECT COUNT(*) FROM project_state_revisions WHERE project_id=?",
            "project_state_revisions",
        ),
        (
            "SELECT COUNT(*) FROM workspace_snapshots WHERE project_id=?",
            "workspace_snapshots",
        ),
        (
            "SELECT COUNT(*) FROM context_archives WHERE project_id=?",
            "context_archives",
        ),
        (
            "SELECT COUNT(*) FROM exploration_families WHERE project_id=?",
            "exploration_families",
        ),
        (
            "SELECT COUNT(*) FROM exploration_checkpoints WHERE project_id=?",
            "exploration_checkpoints",
        ),
        (
            "SELECT COUNT(*) FROM explorations WHERE id='gone-explore-id'",
            "explorations",
        ),
        (
            "SELECT COUNT(*) FROM exploration_baseline_entities WHERE checkpoint_id='gone-checkpoint'",
            "exploration_baseline_entities",
        ),
        (
            "SELECT COUNT(*) FROM exploration_baseline_artifact_heads WHERE checkpoint_id='gone-checkpoint'",
            "exploration_baseline_artifact_heads",
        ),
        (
            "SELECT COUNT(*) FROM exploration_effects WHERE exploration_id='gone-explore-id'",
            "exploration_effects",
        ),
        (
            "SELECT COUNT(*) FROM exploration_promotions WHERE exploration_id='gone-explore-id'",
            "exploration_promotions",
        ),
        (
            "SELECT COUNT(*) FROM artifact_heads WHERE project_id=?",
            "artifact_heads",
        ),
        (
            "SELECT COUNT(*) FROM project_plugins WHERE project_id=?",
            "project_plugins",
        ),
        (
            "SELECT COUNT(*) FROM session_branch_merges WHERE id='gone-merge'",
            "session_branch_merges",
        ),
        (
            "SELECT COUNT(*) FROM ask_user_requests WHERE frame_id='gone-main'",
            "ask_user_requests",
        ),
        (
            "SELECT COUNT(*) FROM session_imports WHERE frame_id='gone-main'",
            "session_imports",
        ),
        (
            "SELECT COUNT(*) FROM codex_imports WHERE frame_id='gone-main'",
            "codex_imports",
        ),
        (
            "SELECT COUNT(*) FROM frames WHERE project_id=?",
            "frames",
        ),
    ] {
        let bind = if sql.contains('?') { "gone" } else { "" };
        let count = if sql.contains('?') {
            count_bound(&store, sql, bind).await
        } else {
            sqlx::query_scalar(sql)
                .fetch_one(&store.pool)
                .await
                .unwrap()
        };
        assert_eq!(count, 0, "orphan row remains in {label}");
    }

    assert!(store
        .due_schedules(500)
        .await
        .unwrap()
        .iter()
        .all(|row| { row.project_id != "gone" && row.id != "gone-sched" }));
    assert_eq!(
        store
            .due_schedules(500)
            .await
            .unwrap()
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["keep-sched"]
    );
    assert!(store.get_project("keep").await.unwrap().is_some());
    assert_eq!(
        count_bound(
            &store,
            "SELECT COUNT(*) FROM project_plugins WHERE project_id=?",
            "keep"
        )
        .await,
        1
    );
    assert!(store
        .get_plugin_installation("cascade-plugin", "1.0.0")
        .await
        .unwrap()
        .is_some());
    let memories = store.list_global_memories(10).await.unwrap();
    let mem_gone = memories.iter().find(|m| m.id == "mem-gone").unwrap();
    assert_eq!(mem_gone.source_frame_id, None);
    let mem_keep = memories.iter().find(|m| m.id == "mem-keep").unwrap();
    assert_eq!(mem_keep.source_frame_id.as_deref(), Some("keep-main"));

    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn delete_session_clears_later_frame_tables() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_delete_session_cascade_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .create_frame("other", "p", "OPERON", "m")
        .await
        .unwrap();

    let mut workflow = AgentWorkflow::new("wf", "p", "workspace", "Delivery").unwrap();
    workflow.frame_id = Some("f".into());
    let step = nested_test_step("step", "wf", false, 1);
    store
        .create_agent_workflow_plan(&workflow, &[step])
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_workflow_deliveries(\
           id,workflow_id,frame_id,generation,auto_resume,result_json,message_seq,delivered_at,\
           resume_status,resume_error,presented_at,created_at,updated_at\
         ) VALUES('delivery','wf','f',1,0,NULL,NULL,NULL,'disabled',NULL,NULL,1,1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    store
        .insert_ask_user_request("ask-1", "f", r#"{"q":"ok?"}"#)
        .await
        .unwrap();
    store
        .record_session_import("import-1", "f", "/tmp/session.json")
        .await
        .unwrap();
    store
        .record_codex_import("codex-1", "f", "/tmp/codex.jsonl")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO session_branch_merges(\
           id,source_frame_id,branch_frame_id,checkpoint_user_index,checkpoint_kind,\
           summary_message_seq,guard_hash,created_at\
         ) VALUES('merge-1','f','other',0,'before_user',1,'c',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    store
        .insert_global_memory(&GlobalMemory {
            id: "mem-session".into(),
            content: "session sourced".into(),
            source_frame_id: Some("f".into()),
            source_turn_index: Some(0),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .create_schedule(&ScheduleRecord {
            id: "sched-f".into(),
            replace_previous_turn: false,
            project_id: "p".into(),
            frame_id: Some("f".into()),
            name: "After session".into(),
            prompt: "Keep firing".into(),
            skill: None,
            interval_secs: 60,
            enabled: true,
            next_run_at: 100,
            last_run_at: None,
            created_at: 1,
            updated_at: 1,
            host: None,
        })
        .await
        .unwrap();
    store
        .record_schedule_run(&ScheduleRunRecord {
            id: "sched-run-f".into(),
            schedule_id: "sched-f".into(),
            frame_id: Some("f".into()),
            status: "fired".into(),
            error: None,
            fired_at: 100,
        })
        .await
        .unwrap();

    store.delete_session("f", "p").await.unwrap();

    for (sql, label) in [
        (
            "SELECT COUNT(*) FROM agent_workflow_deliveries WHERE frame_id='f'",
            "agent_workflow_deliveries",
        ),
        (
            "SELECT COUNT(*) FROM session_branch_merges WHERE id='merge-1'",
            "session_branch_merges",
        ),
        (
            "SELECT COUNT(*) FROM ask_user_requests WHERE frame_id='f'",
            "ask_user_requests",
        ),
        (
            "SELECT COUNT(*) FROM session_imports WHERE frame_id='f'",
            "session_imports",
        ),
        (
            "SELECT COUNT(*) FROM codex_imports WHERE frame_id='f'",
            "codex_imports",
        ),
        ("SELECT COUNT(*) FROM frames WHERE id='f'", "frames"),
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "orphan row remains in {label}");
    }
    assert!(store.get_agent_workflow("wf").await.unwrap().is_some());
    assert_eq!(
        store
            .get_schedule("sched-f")
            .await
            .unwrap()
            .unwrap()
            .frame_id,
        None
    );
    assert_eq!(
        store.list_schedule_runs("sched-f", 10).await.unwrap()[0].frame_id,
        None
    );
    assert_eq!(
        store
            .list_global_memories(10)
            .await
            .unwrap()
            .iter()
            .find(|m| m.id == "mem-session")
            .unwrap()
            .source_frame_id,
        None
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn recent_sessions_detail_last_role() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_store_recent_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();

    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::user("q"))
        .await
        .unwrap();
    store
        .append_message("f1", 2, &Message::assistant("done"))
        .await
        .unwrap();

    store.create_frame("f2", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f2", 1, &Message::user("only user"))
        .await
        .unwrap();

    let details = store.list_recent_sessions_detail(10).await.unwrap();
    let f1 = details.iter().find(|d| d.id == "f1").unwrap();
    assert_eq!(f1.last_role.as_deref(), Some("assistant"));
    let f2 = details.iter().find(|d| d.id == "f2").unwrap();
    assert_eq!(f2.last_role.as_deref(), Some("user"));
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn mark_frame_seen_clears_unseen_until_new_activity() {
    let tmp = std::env::temp_dir().join(format!("wisp_store_seen_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::user("q"))
        .await
        .unwrap();
    store
        .append_message("f1", 2, &Message::assistant("done"))
        .await
        .unwrap();

    let unseen_of = |rows: Vec<(String, Option<String>, bool)>| {
        rows.into_iter().find(|r| r.0 == "f1").unwrap().2
    };
    assert!(unseen_of(store.list_session_last_roles("p").await.unwrap()));

    store.mark_frame_seen("f1").await.unwrap();
    assert!(!unseen_of(
        store.list_session_last_roles("p").await.unwrap()
    ));
    let found = store
        .search_sessions(None, "", 10, None, None)
        .await
        .unwrap();
    assert!(!found.iter().find(|s| s.id == "f1").unwrap().unseen);

    // New activity after the seen snapshot flips it back. Message ts comes
    // from the wall clock at whole-second resolution, so nudge it forward.
    store
        .append_message("f1", 3, &Message::assistant("more"))
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET ts = ts + 10 WHERE frame_id='f1' AND seq=3")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(unseen_of(store.list_session_last_roles("p").await.unwrap()));
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn recent_sessions_detail_respects_limit() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_recent_lim_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for i in 0..7 {
        let fid = format!("f{i}");
        store.create_frame(&fid, "p", "OPERON", "m").await.unwrap();
        store
            .append_message(&fid, 1, &Message::user(&format!("msg {i}")))
            .await
            .unwrap();
    }
    let recent = store.list_recent_sessions_detail(5).await.unwrap();
    assert_eq!(recent.len(), 5);
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn migrate_adds_folder_id_on_legacy_db() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_store_legacy_{}.sqlite", uuid::Uuid::new_v4()));
    {
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", tmp.display()))
            .unwrap()
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        // Pre-folder schema: frames without folder_id, no folders table.
        sqlx::query(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT, description TEXT, \
             workspace_dir TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE frames (id TEXT PRIMARY KEY, parent_frame_id TEXT, root_frame_id TEXT, \
             agent_name TEXT NOT NULL, status TEXT NOT NULL, project_id TEXT, model TEXT, \
             input_tokens INTEGER, output_tokens INTEGER, created_at INTEGER NOT NULL, \
             updated_at INTEGER NOT NULL, completed_at INTEGER, title TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE messages (id TEXT PRIMARY KEY, frame_id TEXT NOT NULL, seq INTEGER NOT NULL, \
             role TEXT NOT NULL, content TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, \
             reasoning TEXT, ts INTEGER NOT NULL, model_name TEXT, UNIQUE(frame_id, seq))",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::user("legacy"))
        .await
        .unwrap();
    let sessions = store.list_sessions("p").await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].3.is_none());
    let _ = std::fs::remove_file(&tmp);
}

/// A v0.7-era database has no migration markers, so 0000_init.sql runs against
/// its `artifacts` table, which predates `logical_key`. The init script must
/// not index columns a legacy table gains only in later steps.
#[tokio::test]
async fn migrate_opens_legacy_db_whose_artifacts_lack_logical_key() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_legacy_artifacts_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    {
        let opts = SqliteConnectOptions::new()
            .filename(&tmp)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT, description TEXT, \
             workspace_dir TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
            "CREATE TABLE frames (id TEXT PRIMARY KEY, parent_frame_id TEXT, root_frame_id TEXT, \
             agent_name TEXT NOT NULL, status TEXT NOT NULL, project_id TEXT, model TEXT, \
             input_tokens INTEGER, output_tokens INTEGER, created_at INTEGER NOT NULL, \
             updated_at INTEGER NOT NULL, completed_at INTEGER, title TEXT)",
            "CREATE TABLE artifacts (id TEXT PRIMARY KEY, \
             project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, \
             root_frame_id TEXT NOT NULL REFERENCES frames(id) ON DELETE CASCADE, \
             filename TEXT NOT NULL, content_type TEXT NOT NULL, storage_path TEXT NOT NULL, \
             created_at INTEGER NOT NULL)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        pool.close().await;
    }
    let store = Store::open(&tmp).await.unwrap();
    let indexed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type='index' AND name='ix_artifacts_project_logical_key')",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(
        indexed,
        "the logical-key index is created once the column exists"
    );
    let _ = std::fs::remove_file(&tmp);
}

/// A v0-era database that already recorded `0000_initial_schema`, so the
/// current 0000_init.sql (folders, extra columns) never runs. Opening it
/// after jumping to HEAD must still list sessions and folders.
#[tokio::test]
async fn upgrade_from_recorded_initial_schema_can_list_sessions() {
    let tmp = std::env::temp_dir().join(format!("wisp_store_jump_{}.sqlite", uuid::Uuid::new_v4()));
    {
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", tmp.display()))
            .unwrap()
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE wisp_schema_migrations (\
             version TEXT PRIMARY KEY, applied_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO wisp_schema_migrations(version,applied_at) VALUES(?,1)")
            .bind(INITIAL_SCHEMA_MIGRATION)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT, description TEXT, \
             created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE frames (id TEXT PRIMARY KEY, parent_frame_id TEXT, root_frame_id TEXT, \
             agent_name TEXT NOT NULL, status TEXT NOT NULL, project_id TEXT, model TEXT, \
             input_tokens INTEGER, output_tokens INTEGER, created_at INTEGER NOT NULL, \
             updated_at INTEGER NOT NULL, completed_at INTEGER)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE messages (id TEXT PRIMARY KEY, frame_id TEXT NOT NULL, seq INTEGER NOT NULL, \
             role TEXT NOT NULL, content TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, \
             reasoning TEXT, ts INTEGER NOT NULL, UNIQUE(frame_id, seq))",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE artifacts (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, \
             root_frame_id TEXT NOT NULL, filename TEXT NOT NULL, content_type TEXT NOT NULL, \
             storage_path TEXT NOT NULL, created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::user("jumped versions"))
        .await
        .unwrap();
    let sessions = store.list_sessions("p").await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].0, "f1");
    assert!(store.list_folders("p").await.unwrap().is_empty());
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn folder_crud_and_move() {
    let tmp =
        std::env::temp_dir().join(format!("wisp_store_folder_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f1", 1, &Message::user("in folder"))
        .await
        .unwrap();
    store.create_frame("f2", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f2", 1, &Message::user("ungrouped"))
        .await
        .unwrap();

    store.create_folder("d1", "p", "Research").await.unwrap();
    let folders = store.list_folders("p").await.unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].1, "Research");

    store
        .move_session_to_folder("f1", "p", Some("d1"))
        .await
        .unwrap();
    let sessions = store.list_sessions("p").await.unwrap();
    let f1 = sessions.iter().find(|s| s.0 == "f1").unwrap();
    assert_eq!(f1.3.as_deref(), Some("d1"));
    let f2 = sessions.iter().find(|s| s.0 == "f2").unwrap();
    assert!(f2.3.is_none());

    store.rename_folder("d1", "p", "Analysis").await.unwrap();
    let folders = store.list_folders("p").await.unwrap();
    assert_eq!(folders[0].1, "Analysis");

    // Reordering sticks, ignores other projects' ids, and new folders append.
    store.create_folder("d2", "p", "Figures").await.unwrap();
    let order =
        |folders: Vec<(String, String, i64)>| folders.into_iter().map(|f| f.0).collect::<Vec<_>>();
    assert_eq!(order(store.list_folders("p").await.unwrap()), ["d1", "d2"]);
    store
        .reorder_folders("p", &["d2".into(), "missing".into(), "d1".into()])
        .await
        .unwrap();
    assert_eq!(order(store.list_folders("p").await.unwrap()), ["d2", "d1"]);
    store.create_folder("d3", "p", "Tables").await.unwrap();
    assert_eq!(
        order(store.list_folders("p").await.unwrap()),
        ["d2", "d1", "d3"]
    );
    store.delete_folder("d2", "p").await.unwrap();
    store.delete_folder("d3", "p").await.unwrap();

    store.delete_folder("d1", "p").await.unwrap();
    assert!(store.list_folders("p").await.unwrap().is_empty());
    let sessions = store.list_sessions("p").await.unwrap();
    let f1 = sessions.iter().find(|s| s.0 == "f1").unwrap();
    assert!(f1.3.is_none(), "session kept after folder delete");

    store.move_session_to_folder("f1", "p", None).await.unwrap();
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn session_transcripts_copy_and_move_between_projects() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_session_transfer_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("source", "Source", "/workspace/source")
        .await
        .unwrap();
    store
        .create_project("target", "Target", "/workspace/target")
        .await
        .unwrap();
    store
        .create_frame("original", "source", "OPERON", "model")
        .await
        .unwrap();
    store
        .append_message("original", 1, &Message::user("transfer this conversation"))
        .await
        .unwrap();
    store
        .append_message("original", 2, &Message::assistant("copied answer"))
        .await
        .unwrap();
    store
        .rename_session("original", "source", "Cross-project analysis")
        .await
        .unwrap();
    store
        .upsert_session_review(
            "original",
            "review-original",
            2,
            r#"{"summary":"looks good"}"#,
        )
        .await
        .unwrap();
    store
        .append_session_ui_event(
            "original",
            1,
            r#"{"kind":"MessageBoundary","frame_id":"original","seq":1}"#,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO runs(\
            id,project_id,frame_id,context_id,title,kind,status,input_refs_json,\
            output_specs_json,created_at,env_snapshot_json\
         ) VALUES('run-original','source','original','local','Run','local','succeeded','[]','[]',1,'{}')",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO artifacts(\
            id,project_id,root_frame_id,filename,content_type,storage_path,created_at\
         ) VALUES('artifact-original','source','original','result.txt','text/plain','results/result.txt',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();

    store
        .copy_session_to_project("original", "source", "target", "copied")
        .await
        .unwrap();

    assert_eq!(
        store.frame_project_id("copied").await.unwrap().as_deref(),
        Some("target")
    );
    assert_eq!(store.load_messages("copied").await.unwrap().len(), 2);
    assert_eq!(
        store
            .load_session_transcript_page("copied", None, 100)
            .await
            .unwrap()
            .reviews,
        vec![(2, r#"{"summary":"looks good"}"#.into())]
    );
    let copied_events = store.load_session_ui_events("copied").await.unwrap();
    assert_eq!(copied_events.len(), 1);
    assert!(copied_events[0].contains(r#""frame_id":"copied""#));
    let copied = store.list_sessions("target").await.unwrap();
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].1, "Cross-project analysis");
    assert_eq!(store.list_sessions("source").await.unwrap().len(), 1);

    assert!(store
        .copy_session_to_project("original", "source", "source", "same-project")
        .await
        .is_err());
    assert!(store
        .copy_session_to_project("original", "source", "missing", "missing-project")
        .await
        .is_err());

    store
        .move_session_to_project("original", "source", "target", "moved")
        .await
        .unwrap();
    assert!(store.frame_project_id("original").await.unwrap().is_none());
    assert!(store.list_sessions("source").await.unwrap().is_empty());
    assert_eq!(
        store.frame_project_id("moved").await.unwrap().as_deref(),
        Some("target")
    );
    assert_eq!(store.load_messages("moved").await.unwrap().len(), 2);
    assert!(
        store.load_session_ui_events("moved").await.unwrap()[0].contains(r#""frame_id":"moved""#)
    );
    assert_eq!(store.list_sessions("target").await.unwrap().len(), 2);

    let source_review_count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM session_reviews WHERE frame_id='original'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    let source_event_count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM session_ui_events WHERE frame_id='original'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(source_review_count.0, 0);
    assert_eq!(source_event_count.0, 0);
    let source_run_frame: (Option<String>,) =
        sqlx::query_as("SELECT frame_id FROM runs WHERE id='run-original'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    let source_artifact_count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM artifacts WHERE id='artifact-original'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert!(source_run_frame.0.is_none());
    assert_eq!(source_artifact_count.0, 0);

    drop(store);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn execution_context_id_parsing_and_serialization() {
    assert_eq!(
        ExecutionContextKind::from_id("local").unwrap(),
        ExecutionContextKind::Local
    );
    assert_eq!(
        ExecutionContextKind::from_id("ssh:gpu-server").unwrap(),
        ExecutionContextKind::Ssh
    );
    assert_eq!(
        ExecutionContextKind::from_id("wsl:Ubuntu-22.04").unwrap(),
        ExecutionContextKind::Wsl
    );

    for bad in ["", " local", "ssh:", "wsl:", "ssh:gpu host", "docker:lab"] {
        assert!(
            ExecutionContextKind::from_id(bad).is_err(),
            "{bad:?} should be rejected"
        );
    }

    let ctx = ExecutionContext::new("ssh:gpu-server", "GPU server").unwrap();
    let json = serde_json::to_value(&ctx).unwrap();
    assert_eq!(json["id"], "ssh:gpu-server");
    assert_eq!(json["kind"], "ssh");
    assert_eq!(json["config_json"], "{}");
    assert_eq!(json["capabilities_json"], "{}");
}

#[tokio::test]
async fn execution_context_store_roundtrip() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_context_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();

    let mut ctx = ExecutionContext::new("ssh:gpu-server", "GPU server").unwrap();
    ctx.config_json = r#"{"alias":"gpu-server"}"#.into();
    ctx.capabilities_json = r#"{"gpu_summary":"A100"}"#.into();
    ctx.last_probe_at = Some(123);
    ctx.last_probe_status = Some("ok".into());
    store.upsert_execution_context(&ctx).await.unwrap();

    let got = store
        .get_execution_context("ssh:gpu-server")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.id, "ssh:gpu-server");
    assert_eq!(got.kind, ExecutionContextKind::Ssh);
    assert_eq!(got.label, "GPU server");
    assert_eq!(got.config_json, r#"{"alias":"gpu-server"}"#);
    assert_eq!(got.capabilities_json, r#"{"gpu_summary":"A100"}"#);
    assert_eq!(got.last_probe_at, Some(123));
    assert_eq!(got.last_probe_status.as_deref(), Some("ok"));
    assert!(got.last_probe_error.is_none());

    let mut updated = got.clone();
    updated.label = "Updated GPU".into();
    updated.last_probe_status = Some("error".into());
    updated.last_probe_error = Some("ssh failed".into());
    store.upsert_execution_context(&updated).await.unwrap();

    let list = store.list_execution_contexts().await.unwrap();
    assert_eq!(list.len(), 2);
    let ssh = list.iter().find(|ctx| ctx.id == "ssh:gpu-server").unwrap();
    assert_eq!(ssh.label, "Updated GPU");
    assert_eq!(ssh.last_probe_error.as_deref(), Some("ssh failed"));

    store
        .delete_execution_context("ssh:gpu-server")
        .await
        .unwrap();
    assert!(store
        .get_execution_context("ssh:gpu-server")
        .await
        .unwrap()
        .is_none());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn execution_context_selection_is_isolated_per_session() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_session_contexts_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "Project", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store.create_frame("f2", "p", "OPERON", "m").await.unwrap();
    store
        .upsert_execution_context(&ExecutionContext::new("ssh:gpu", "GPU").unwrap())
        .await
        .unwrap();

    store
        .set_session_execution_context_enabled("f1", "ssh:gpu", true)
        .await
        .unwrap();
    assert_eq!(
        store
            .list_session_execution_context_ids("f1")
            .await
            .unwrap(),
        vec!["ssh:gpu"]
    );
    assert!(store
        .list_session_execution_context_ids("f2")
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .session_execution_context_enabled("f1", "ssh:gpu")
        .await
        .unwrap());
    assert!(store
        .set_session_execution_context_enabled("f1", "local", true)
        .await
        .unwrap_err()
        .to_string()
        .contains("always available"));

    store
        .set_session_execution_context_enabled("f1", "ssh:gpu", false)
        .await
        .unwrap();
    assert!(store
        .list_session_execution_context_ids("f1")
        .await
        .unwrap()
        .is_empty());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn detaching_session_default_clears_the_conversation_snapshot() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_session_default_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "Project", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .upsert_execution_context(&ExecutionContext::new("ssh:gpu", "GPU").unwrap())
        .await
        .unwrap();
    store
        .upsert_execution_context(&ExecutionContext::new("ssh:cpu", "CPU").unwrap())
        .await
        .unwrap();

    store
        .set_session_execution_context_enabled("f1", "ssh:gpu", true)
        .await
        .unwrap();
    store
        .set_session_execution_context_enabled("f1", "ssh:cpu", true)
        .await
        .unwrap();
    store
        .set_session_default_execution_context("f1", Some("ssh:gpu"))
        .await
        .unwrap();
    assert_eq!(
        store
            .session_default_execution_context("f1")
            .await
            .unwrap()
            .as_deref(),
        Some("ssh:gpu")
    );

    store
        .set_session_execution_context_enabled("f1", "ssh:cpu", false)
        .await
        .unwrap();
    assert_eq!(
        store
            .session_default_execution_context("f1")
            .await
            .unwrap()
            .as_deref(),
        Some("ssh:gpu")
    );

    store
        .set_session_execution_context_enabled("f1", "ssh:gpu", false)
        .await
        .unwrap();
    assert_eq!(
        store.session_default_execution_context("f1").await.unwrap(),
        None
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn store_open_memory_shares_pool_connections_and_isolates_stores() {
    let store = Store::open(Path::new(":memory:")).await.unwrap();
    let mut connections = Vec::new();
    // Hold every connection so the check cannot reuse one initialized handle.
    for _ in 0..4 {
        connections.push(store.pool.acquire().await.unwrap());
    }
    sqlx::query("INSERT INTO settings(key,value) VALUES('memory_pool_test','shared')")
        .execute(&mut *connections[0])
        .await
        .unwrap();
    for connection in &mut connections {
        let value: String =
            sqlx::query_scalar("SELECT value FROM settings WHERE key='memory_pool_test'")
                .fetch_one(&mut **connection)
                .await
                .unwrap();
        assert_eq!(value, "shared");
    }
    let independent = Store::open(Path::new(":memory:")).await.unwrap();
    assert!(independent
        .get_setting("memory_pool_test")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn store_open_preserves_literal_canonical_database_paths() {
    let root = tempfile::tempdir().unwrap();
    // On Windows canonicalization also exercises the extended-length prefix.
    let path = std::fs::canonicalize(root.path())
        .unwrap()
        .join("研究%20#state.sqlite");
    let store = Store::open(&path).await.unwrap();
    store
        .set_setting("literal_path_test", "saved")
        .await
        .unwrap();
    Store::close_pool(&store.pool).await;
    assert!(path.is_file());
    let reopened = Store::open(&path).await.unwrap();
    assert_eq!(
        reopened
            .get_setting("literal_path_test")
            .await
            .unwrap()
            .as_deref(),
        Some("saved")
    );
    Store::close_pool(&reopened.pool).await;
}

#[tokio::test]
async fn store_open_records_migrations_and_seeds_local_context() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_migrations_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();

    assert!(store
        .get_execution_context("local")
        .await
        .unwrap()
        .is_some());
    // The public list is chronological. When opening crosses a timestamp
    // boundary, application order can differ from version order; this check
    // verifies the recorded versions, independently of wall-clock timing.
    let mut recorded_versions = store.schema_migrations().await.unwrap();
    recorded_versions.sort();
    assert_eq!(
        recorded_versions,
        vec![
            INITIAL_SCHEMA_MIGRATION.to_string(),
            CONTROL_PLANE_MIGRATION.to_string(),
            ARTIFACT_LINEAGE_MIGRATION.to_string(),
            SSH_RUN_CONTROL_MIGRATION.to_string(),
            RUN_LIFECYCLE_LEASE_MIGRATION.to_string(),
            PROPOSED_PLANS_MIGRATION.to_string(),
            CODEX_TURN_CONFIGS_MIGRATION.to_string(),
            ACP_SESSIONS_MIGRATION.to_string(),
            SESSION_REVIEWS_MIGRATION.to_string(),
            SESSION_UI_EVENTS_MIGRATION.to_string(),
            PROJECT_SYNC_STATE_MIGRATION.to_string(),
            SESSION_HISTORY_INDEX_MIGRATION.to_string(),
            MESSAGE_RESOURCE_LINKS_MIGRATION.to_string(),
            SESSION_EXECUTION_CONTEXTS_MIGRATION.to_string(),
            AGENT_WORKFLOWS_MIGRATION.to_string(),
            AGENT_WORKFLOW_CONTRACTS_MIGRATION.to_string(),
            AGENT_WORKFLOW_PLANS_MIGRATION.to_string(),
            AGENT_WORKFLOW_ATTEMPTS_MIGRATION.to_string(),
            RUN_PROGRESS_MIGRATION.to_string(),
            AGENT_WORKFLOW_DELIVERIES_MIGRATION.to_string(),
            AGENT_WORKFLOW_LINEAGE_MIGRATION.to_string(),
            PLUGIN_INSTALLATIONS_MIGRATION.to_string(),
            FRAME_SEEN_MIGRATION.to_string(),
            SESSION_PINNED_MIGRATION.to_string(),
            CODEX_IMPORTS_MIGRATION.to_string(),
            EXTERNAL_SESSION_CACHE_MIGRATION.to_string(),
            TURN_FILE_UNDO_MIGRATION.to_string(),
            SESSION_BRANCH_LINEAGE_MIGRATION.to_string(),
            ASK_USER_REQUESTS_MIGRATION.to_string(),
            RUN_ARTIFACT_LINEAGE_MIGRATION.to_string(),
            PUBLICATION_DOMAIN_MIGRATION.to_string(),
            PUBLICATION_FREEZE_MIGRATION.to_string(),
            PUBLICATION_VERIFICATION_MIGRATION.to_string(),
            AGENT_WORKFLOW_RUN_ACTIVITIES_MIGRATION.to_string(),
            METHOD_SEARCH_MIGRATION.to_string(),
            METHOD_SEARCH_CONTROL_MIGRATION.to_string(),
            SESSION_IMPORTS_MIGRATION.to_string(),
            EXPLORATION_BRANCHES_MIGRATION.to_string(),
            PROJECT_STATE_REVISIONS_MIGRATION.to_string(),
            GLOBAL_MEMORIES_MIGRATION.to_string(),
            SESSION_REASONING_EFFORT_MIGRATION.to_string(),
            SESSION_BRANCH_MERGE_MIGRATION.to_string(),
            EXPLORATION_PROMOTION_RECOVERY_MIGRATION.to_string(),
            RUN_HARVEST_STATE_MIGRATION.to_string(),
            CONTEXT_STORAGE_PREFS_MIGRATION.to_string(),
            RUN_CLEANUP_STATE_MIGRATION.to_string(),
            REMOTE_STAGING_MIGRATION.to_string(),
            RUN_RETENTION_MIGRATION.to_string(),
            SCHEDULES_MIGRATION.to_string(),
            ARTIFACT_SOURCE_DISCARDED_MIGRATION.to_string(),
            RUN_LOG_PULL_MIGRATION.to_string(),
            ORPHAN_FILE_RETENTION_MIGRATION.to_string(),
            RUN_REVIEW_DISMISSED_MIGRATION.to_string(),
            SESSION_SERVICE_TIER_MIGRATION.to_string(),
            RESEARCH_JOURNAL_MIGRATION.to_string(),
            EXPLORATION_HISTORY_MIGRATION.to_string(),
            PROJECT_STARS_MIGRATION.to_string(),
            RESEARCH_ARCHIVES_MIGRATION.to_string(),
            CONTEXT_EPOCHS_MIGRATION.to_string(),
            CONTEXT_EPOCH_IDENTITY_MIGRATION.to_string(),
            ACP_AGENT_SELECTION_MIGRATION.to_string(),
            SESSION_SHELVED_MIGRATION.to_string(),
            SESSION_FILE_OPERATIONS_MIGRATION.to_string(),
            SESSION_TIMERS_MIGRATION.to_string(),
            SERVER_TURNS_MIGRATION.to_string(),
            SESSION_SUBAGENT_MODEL_MIGRATION.to_string(),
            SCHEDULE_HOST_MIGRATION.to_string(),
            PROJECT_DATABASE_RECOVERIES_MIGRATION.to_string(),
            MESSAGE_SEARCH_TEXT_MIGRATION.to_string(),
            SESSION_EVENT_KIND_INDEXES_MIGRATION.to_string(),
            EXTERNAL_SESSION_ORIGINS_MIGRATION.to_string(),
            CODEX_THREAD_CACHE_MIGRATION.to_string(),
            AGENT_WORKFLOW_EXECUTION_ROUNDS_MIGRATION.to_string(),
        ]
    );
    let first_open_migrations = store.schema_migrations().await.unwrap();

    // Idempotency: opening the same file again must neither re-run migrations
    // nor seed a second `local` execution context.
    store.pool.close().await;
    let store = Store::open(&tmp).await.unwrap();
    assert_eq!(
        store.schema_migrations().await.unwrap(),
        first_open_migrations,
        "a second open must leave the recorded migration set unchanged"
    );
    let locals = store
        .list_execution_contexts()
        .await
        .unwrap()
        .into_iter()
        .filter(|ctx| ctx.id == "local")
        .count();
    assert_eq!(locals, 1, "the seeded local context must not be duplicated");

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn context_storage_prefs_validate_and_round_trip() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_storage_prefs_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();

    assert!(store
        .get_context_storage_prefs("p", "ssh:gpu")
        .await
        .unwrap()
        .is_none());
    let mut prefs = ContextStoragePrefs {
        project_id: "p".into(),
        context_id: "ssh:gpu".into(),
        remote_data_root: "~/wisp/proj/data".into(),
        remote_workdir_root: ".wisp-science/runs".into(),
        local_results_dir: "remote/gpu".into(),
        created_at: 0,
        updated_at: 0,
    };
    store.upsert_context_storage_prefs(&prefs).await.unwrap();
    let stored = store
        .get_context_storage_prefs("p", "ssh:gpu")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.remote_data_root, "~/wisp/proj/data");

    prefs.remote_data_root = "/data/wisp/proj".into();
    prefs.local_results_dir = "results/from-gpu".into();
    store.upsert_context_storage_prefs(&prefs).await.unwrap();
    let updated = store
        .get_context_storage_prefs("p", "ssh:gpu")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.remote_data_root, "/data/wisp/proj");
    assert_eq!(updated.local_results_dir, "results/from-gpu");
    assert_eq!(updated.created_at, stored.created_at);

    // Validation matrix: traversal, escapes, absolute local dirs all rejected.
    for (field, value) in [
        ("remote_data_root", "~/wisp/../etc"),
        ("remote_data_root", "$HOME/data"),
        ("remote_data_root", "a b"),
        ("remote_data_root", ""),
        ("remote_workdir_root", "/absolute/runs"),
        ("remote_workdir_root", "~/runs"),
        ("remote_workdir_root", "runs/.."),
        ("local_results_dir", "/absolute"),
        ("local_results_dir", "../outside"),
        ("local_results_dir", "a;b"),
    ] {
        let mut bad = updated.clone();
        match field {
            "remote_data_root" => bad.remote_data_root = value.into(),
            "remote_workdir_root" => bad.remote_workdir_root = value.into(),
            _ => bad.local_results_dir = value.into(),
        }
        assert!(
            store.upsert_context_storage_prefs(&bad).await.is_err(),
            "{field}={value} should be rejected"
        );
    }

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn remote_staging_ledger_round_trips_and_counts_external_references() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_remote_staging_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    let entry = RemoteStagingEntry::new(
        "p",
        "ssh:gpu",
        None,
        "~/wisp/proj/data/input.fasta",
        "transfer",
    );
    store.record_remote_staging(&entry).await.unwrap();
    let mut bad = entry.clone();
    bad.id = "bad".into();
    bad.source = "mystery".into();
    assert!(store.record_remote_staging(&bad).await.is_err());

    let listed = store
        .list_remote_staging("p", "ssh:gpu", false)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        store
            .mark_remote_staging_removed(&[entry.id.clone()])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .mark_remote_staging_removed(&[entry.id.clone()])
            .await
            .unwrap(),
        0
    );
    assert!(store
        .list_remote_staging("p", "ssh:gpu", false)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .list_remote_staging("p", "ssh:gpu", true)
            .await
            .unwrap()
            .len(),
        1
    );

    // External-reference audit counts only head versions on that server.
    store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: logical_artifact_id("p", "path:big.bam"),
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "big.bam".into(),
            content_type: "data".into(),
            storage_path: "ssh://gpu/scratch/proj/artifacts/r1/big.bam".into(),
            logical_key: Some("path:big.bam".into()),
            size_bytes: None,
            checksum: None,
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::External,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    assert_eq!(
        store
            .count_external_references_on_context("p", "ssh://gpu/")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .count_external_references_on_context("p", "ssh://other/")
            .await
            .unwrap(),
        0
    );

    let persist = RemoteStagingEntry::new(
        "p",
        "ssh:gpu",
        Some("r1".into()),
        "/scratch/proj/artifacts/r1/big.bam",
        "harvest_persist",
    );
    assert!(store.ensure_remote_staging(&persist).await.unwrap());
    assert!(!store.ensure_remote_staging(&persist).await.unwrap());
    assert_eq!(
        store
            .list_live_external_uris_on_context("p", "ssh://gpu/")
            .await
            .unwrap(),
        vec!["ssh://gpu/scratch/proj/artifacts/r1/big.bam".to_string()]
    );

    assert_eq!(
        store
            .mark_external_artifacts_source_discarded("ssh://gpu/")
            .await
            .unwrap(),
        1
    );
    assert!(store
        .ssh_uri_source_discarded("ssh://gpu/scratch/proj/artifacts/r1/big.bam")
        .await
        .unwrap());
    assert_eq!(
        store
            .count_external_references_on_context("p", "ssh://gpu/")
            .await
            .unwrap(),
        0
    );
    assert!(store
        .list_live_external_uris_on_context("p", "ssh://gpu/")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .mark_remote_staging_removed_for_context("ssh:gpu")
            .await
            .unwrap(),
        1
    );
    assert!(store
        .list_remote_staging("p", "ssh:gpu", false)
        .await
        .unwrap()
        .is_empty());

    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn auto_harvest_skip_and_lease_hold_are_pure_helpers() {
    assert!(!skip_auto_harvest(None));
    assert!(skip_auto_harvest(Some(1)));
    assert!(require_lifecycle_hold(true, "ok").is_ok());
    assert_eq!(
        require_lifecycle_hold(false, "Run lifecycle lease was lost").unwrap_err(),
        "Run lifecycle lease was lost"
    );
}

#[tokio::test]
async fn backgrounded_run_gets_one_completion_notice_after_it_ends() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_run_background_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let mut owned = RunRecord::new("r", "p", "ssh:gpu", "Align", "ssh_direct");
    owned.frame_id = Some("f".into());
    owned.status = RunStatus::Running;
    store.create_run(&owned).await.unwrap();
    let mut orphan = RunRecord::new("orphan", "p", "local", "Orphan", "command");
    orphan.status = RunStatus::Running;
    store.create_run(&orphan).await.unwrap();
    let mut done = RunRecord::new("done", "p", "local", "Done", "command");
    done.frame_id = Some("f".into());
    done.status = RunStatus::Succeeded;
    store.create_run(&done).await.unwrap();

    assert!(!store.run_background_requested("r").await.unwrap());
    assert!(store.request_run_background("r").await.unwrap());
    // Idempotent, and only for active Runs a conversation owns.
    assert!(!store.request_run_background("r").await.unwrap());
    assert!(!store.request_run_background("orphan").await.unwrap());
    assert!(!store.request_run_background("done").await.unwrap());
    assert!(!store.request_run_background("missing").await.unwrap());
    assert!(store.run_background_requested("r").await.unwrap());
    assert!(!store.run_background_requested("orphan").await.unwrap());
    let summaries = store
        .list_run_summaries_in_scope(&StateScope::mainline("p"))
        .await
        .unwrap();
    let summary = |id: &str| summaries.iter().find(|run| run.id == id).unwrap();
    assert!(summary("r").background_requested_at.is_some());
    assert!(summary("done").background_requested_at.is_none());
    assert_eq!(store.list_pending_background_runs().await.unwrap(), ["r"]);

    // No notice while the Run is still executing.
    assert!(!store.claim_run_background_notice("r").await.unwrap());
    sqlx::query("UPDATE runs SET status='succeeded' WHERE id='r'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store.claim_run_background_notice("r").await.unwrap());
    assert!(!store.claim_run_background_notice("r").await.unwrap());
    assert!(!store.claim_run_background_notice("done").await.unwrap());
    assert!(store
        .list_pending_background_runs()
        .await
        .unwrap()
        .is_empty());
    drop(store);

    // Reopening (the schema-repair path) keeps both columns and their values.
    let reopened = Store::open(&tmp).await.unwrap();
    assert!(reopened.run_background_requested("r").await.unwrap());
    assert!(!reopened.claim_run_background_notice("r").await.unwrap());
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn run_harvest_state_is_recorded_once_and_survives_reopen() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_run_harvest_state_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let mut run = RunRecord::new("r", "p", "local", "Run", "command");
    run.status = RunStatus::Succeeded;
    run.exit_code = Some(0);
    run.last_poll_error = Some("remote artifact registration failed: interrupted download".into());
    store.create_run(&run).await.unwrap();

    assert!(store
        .get_run("r")
        .await
        .unwrap()
        .unwrap()
        .harvested_at
        .is_none());
    assert!(store.mark_run_harvested("r").await.unwrap());
    let harvested = store.get_run("r").await.unwrap().unwrap();
    assert!(harvested.is_harvested());
    assert!(harvested.last_poll_error.is_none());
    assert_eq!(harvested.status, RunStatus::Succeeded);
    assert_eq!(harvested.exit_code, Some(0));
    let harvested_at = store
        .get_run("r")
        .await
        .unwrap()
        .unwrap()
        .harvested_at
        .unwrap();
    // Idempotent: a second mark does not rewrite the timestamp.
    assert!(!store.mark_run_harvested("r").await.unwrap());
    drop(store);

    // Reopening (legacy-database repair path) keeps the column and the value.
    let reopened = Store::open(&tmp).await.unwrap();
    assert_eq!(
        reopened.get_run("r").await.unwrap().unwrap().harvested_at,
        Some(harvested_at)
    );
    assert!(reopened
        .get_run("r")
        .await
        .unwrap()
        .unwrap()
        .last_poll_error
        .is_none());
    assert!(reopened
        .record_run_harvest_error("r", "remote artifact registration failed: boom")
        .await
        .unwrap());
    assert_eq!(
        reopened
            .get_run("r")
            .await
            .unwrap()
            .unwrap()
            .last_poll_error
            .as_deref(),
        Some("remote artifact registration failed: boom")
    );

    // Cleanup state: errors are retryable and cleared by a successful clean.
    assert!(reopened
        .record_run_cleanup_error("r", "rm failed: permission denied")
        .await
        .unwrap());
    let run = reopened.get_run("r").await.unwrap().unwrap();
    assert!(run.cleaned_at.is_none());
    assert_eq!(
        run.cleanup_error.as_deref(),
        Some("rm failed: permission denied")
    );
    assert!(reopened.mark_run_cleaned("r").await.unwrap());
    let run = reopened.get_run("r").await.unwrap().unwrap();
    assert!(run.cleaned_at.is_some());
    assert!(run.cleanup_error.is_none());
    // Idempotent, and errors no longer overwrite a cleaned run.
    assert!(!reopened.mark_run_cleaned("r").await.unwrap());
    assert!(!reopened
        .record_run_cleanup_error("r", "late")
        .await
        .unwrap());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn method_search_state_candidates_and_pause_lifecycle_are_durable() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_method_search_store_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("p", "proj", "workspace")
        .await
        .unwrap();
    store
        .create_frame("f", "p", "OPERON", "model")
        .await
        .unwrap();
    let spec_version = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: Some("spec-v1".into()),
            artifact_id: "spec-artifact".into(),
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "method-search.json".into(),
            content_type: "application/json".into(),
            storage_path: ".wisp/artifacts/sha256/aa/spec.json".into(),
            logical_key: Some("method-search:spec".into()),
            size_bytes: Some(2),
            checksum: Some("a".repeat(64)),
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    let run = RunRecord::new("run", "p", "local", "Method search", "method_search");
    store.create_run(&run).await.unwrap();
    let state = MethodSearchRunState::new("run", &spec_version, "a".repeat(64)).unwrap();
    store.create_method_search_run_state(&state).await.unwrap();
    assert_eq!(
        store.method_search_run_status("run").await.unwrap(),
        Some(RunStatus::Draft)
    );

    let cancel_run = RunRecord::new(
        "cancel-draft",
        "p",
        "local",
        "Cancelled draft",
        "method_search",
    );
    store.create_run(&cancel_run).await.unwrap();
    store
        .create_method_search_run_state(
            &MethodSearchRunState::new("cancel-draft", &spec_version, "a".repeat(64)).unwrap(),
        )
        .await
        .unwrap();
    assert!(store
        .request_run_cancellation("cancel-draft")
        .await
        .unwrap());
    assert_eq!(
        store
            .method_search_run_status("cancel-draft")
            .await
            .unwrap(),
        Some(RunStatus::Cancelling)
    );
    assert!(store
        .claim_run_lifecycle("cancel-draft", "cancel-owner", 60)
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("cancel-draft", "cancel-owner", RunStatus::Cancelled, None,)
        .await
        .unwrap());

    let blob = MethodCandidateBlob {
        id: "blob".into(),
        run_id: "run".into(),
        kind: "source".into(),
        checksum: "b".repeat(64),
        size_bytes: 12,
        storage_path: ".wisp/method-search/run/blobs/bb/source.py".into(),
        created_at: 1,
    };
    store.save_method_candidate_blob(&blob).await.unwrap();
    let mut candidate = MethodCandidate::proposed(
        "candidate",
        "run",
        0,
        "baseline",
        "baseline",
        "b".repeat(64),
        "c".repeat(64),
    )
    .unwrap();
    store.insert_method_candidate(&candidate).await.unwrap();
    assert!(store
        .transition_method_candidate_to_evaluating("candidate")
        .await
        .unwrap());
    candidate.status = MethodCandidateStatus::Succeeded;
    candidate.primary_score = Some(0.5);
    candidate.utility = Some(0.5);
    candidate.source_blob_id = Some("blob".into());
    candidate.metrics_json = serde_json::json!({"accuracy":0.5}).to_string();
    candidate.finished_at = Some(2);
    assert!(store
        .finish_method_candidate(&candidate, MethodCandidateStatus::Evaluating)
        .await
        .unwrap());
    assert_eq!(
        store.list_method_candidates("run").await.unwrap(),
        vec![candidate]
    );

    assert!(store
        .activate_run_lifecycle("run", RunStatus::Running, "owner", 60)
        .await
        .unwrap());
    assert!(store
        .pause_method_search_run_owned("run", "owner", "user requested pause")
        .await
        .unwrap());
    assert_eq!(
        store.method_search_run_status("run").await.unwrap(),
        Some(RunStatus::Paused)
    );
    assert!(!store.project_has_active_runs("p").await.unwrap());
    assert!(store.resume_method_search_run("run").await.unwrap());
    assert_eq!(store.pause_method_searches_for_shutdown().await.unwrap(), 1);
    let shutdown_run = store.get_run("run").await.unwrap().unwrap();
    assert_eq!(shutdown_run.status, RunStatus::Paused);
    assert!(shutdown_run
        .last_poll_error
        .as_deref()
        .unwrap()
        .contains("graceful application shutdown"));
    assert!(store.resume_method_search_run("run").await.unwrap());
    assert_eq!(
        store
            .recover_interrupted_method_search_runs()
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store.method_search_run_status("run").await.unwrap(),
        Some(RunStatus::Paused)
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn run_artifact_lineage_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_run_lineage_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("DROP INDEX IF EXISTS ux_artifacts_project_logical_key")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DROP INDEX IF EXISTS ix_artifacts_project_logical_key")
        .execute(&store.pool)
        .await
        .unwrap();
    for trigger in [
        "trg_evidence_binding_source_project_insert",
        "trg_evidence_binding_source_project_update",
    ] {
        sqlx::query(&format!("DROP TRIGGER {trigger}"))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    for statement in [
        "DROP TABLE run_environment_snapshots",
        "DROP TABLE run_code_snapshots",
        "DROP TABLE run_outputs",
        "DROP TABLE run_inputs",
        "DROP TABLE external_resources",
        "ALTER TABLE artifacts DROP COLUMN logical_key",
        "ALTER TABLE artifact_versions DROP COLUMN materialization",
        "ALTER TABLE artifact_versions DROP COLUMN capture_timing",
        "ALTER TABLE artifact_dependencies DROP COLUMN basis",
        "ALTER TABLE artifact_dependencies DROP COLUMN confidence",
        "ALTER TABLE env_snapshots DROP COLUMN snapshot_json",
        "ALTER TABLE env_snapshots DROP COLUMN hash_algorithm",
    ] {
        sqlx::query(statement).execute(&store.pool).await.unwrap();
    }
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(RUN_ARTIFACT_LINEAGE_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(EXPLORATION_BRANCHES_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    for table in [
        "external_resources",
        "run_inputs",
        "run_outputs",
        "run_code_snapshots",
        "run_environment_snapshots",
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        )
        .bind(table)
        .fetch_one(&repaired.pool)
        .await
        .unwrap();
        assert!(exists, "{table}");
    }
    for (table, column) in [
        ("artifacts", "logical_key"),
        ("artifact_versions", "materialization"),
        ("artifact_versions", "capture_timing"),
        ("artifact_dependencies", "basis"),
        ("artifact_dependencies", "confidence"),
        ("env_snapshots", "snapshot_json"),
        ("env_snapshots", "hash_algorithm"),
    ] {
        assert!(Store::has_column(&repaired.pool, table, column)
            .await
            .unwrap());
    }
    repaired.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn publication_domain_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("DROP TRIGGER trg_evidence_bindings_insert_draft")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE capsule_builds")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(PUBLICATION_DOMAIN_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    let table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type='table' AND name='capsule_builds')",
    )
    .fetch_one(&repaired.pool)
    .await
    .unwrap();
    let trigger_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type='trigger' AND name='trg_evidence_bindings_insert_draft')",
    )
    .fetch_one(&repaired.pool)
    .await
    .unwrap();
    assert!(table_exists);
    assert!(trigger_exists);

    repaired.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn publication_freeze_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_freeze_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    for trigger in [
        "trg_publication_freeze_attempt_revision_insert",
        "trg_publication_freezing_exit",
        "trg_frozen_evidence_artifact_version_delete",
    ] {
        sqlx::query(&format!("DROP TRIGGER {trigger}"))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    for statement in [
        "DROP TABLE publication_freeze_attempts",
        "ALTER TABLE publication_readiness_reports DROP COLUMN target_visibility",
        "ALTER TABLE publication_readiness_reports DROP COLUMN policy_json",
    ] {
        sqlx::query(statement).execute(&store.pool).await.unwrap();
    }
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(PUBLICATION_FREEZE_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    assert!(Store::has_column(
        &repaired.pool,
        "publication_readiness_reports",
        "target_visibility"
    )
    .await
    .unwrap());
    assert!(Store::has_column(
        &repaired.pool,
        "publication_readiness_reports",
        "policy_json"
    )
    .await
    .unwrap());
    for (kind, name) in [
        ("table", "publication_freeze_attempts"),
        ("trigger", "trg_publication_freeze_attempt_revision_insert"),
        ("trigger", "trg_publication_freezing_exit"),
        ("trigger", "trg_frozen_evidence_artifact_version_delete"),
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type=? AND name=?)",
        )
        .bind(kind)
        .bind(name)
        .fetch_one(&repaired.pool)
        .await
        .unwrap();
        assert!(exists, "{kind} {name}");
    }

    repaired.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn publication_verification_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_verification_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("DROP TABLE reproduction_results")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DROP INDEX ix_reproduction_runs_source")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(PUBLICATION_VERIFICATION_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    for (kind, name) in [
        ("table", "reproduction_runs"),
        ("table", "reproduction_results"),
        ("index", "ix_reproduction_runs_revision"),
        ("index", "ix_reproduction_runs_source"),
        ("index", "ix_reproduction_results_run"),
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type=? AND name=?)",
        )
        .bind(kind)
        .bind(name)
        .fetch_one(&repaired.pool)
        .await
        .unwrap();
        assert!(exists, "{kind} {name}");
    }

    repaired.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn turn_file_undo_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_turn_undo_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("ALTER TABLE message_resource_links DROP COLUMN created_artifact")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE message_resource_links DROP COLUMN created_version")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE turn_file_undo")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(TURN_FILE_UNDO_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let columns = sqlx::query("PRAGMA table_info(message_resource_links)")
        .fetch_all(&reopened.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String, _>("name").unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert!(columns.contains("created_artifact"));
    assert!(columns.contains("created_version"));
    let undo_table: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='turn_file_undo'",
    )
    .fetch_one(&reopened.pool)
    .await
    .unwrap();
    assert_eq!(undo_table, 1);
    reopened.pool.close().await;

    Store::open(&tmp).await.unwrap().pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn agent_workflow_contract_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_workflow_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("ALTER TABLE agent_workflow_steps DROP COLUMN budget_json")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(AGENT_WORKFLOW_CONTRACTS_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let columns = sqlx::query("PRAGMA table_info(agent_workflow_steps)")
        .fetch_all(&reopened.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String, _>("name").unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert!(columns.contains("input_contract_json"));
    assert!(columns.contains("output_contract_json"));
    assert!(columns.contains("budget_json"));
    assert!(reopened
        .schema_migrations()
        .await
        .unwrap()
        .contains(&AGENT_WORKFLOW_CONTRACTS_MIGRATION.to_string()));
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_plan_migration_repairs_partial_application() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_plan_partial_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("ALTER TABLE agent_workflow_steps DROP COLUMN spec_json")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(AGENT_WORKFLOW_PLANS_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let columns = sqlx::query("PRAGMA table_info(agent_workflow_steps)")
        .fetch_all(&reopened.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String, _>("name").unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert!(columns.contains("template_id"));
    assert!(columns.contains("spec_json"));
    assert!(reopened
        .schema_migrations()
        .await
        .unwrap()
        .contains(&AGENT_WORKFLOW_PLANS_MIGRATION.to_string()));
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_attempt_migration_is_retry_safe() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_attempt_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("DROP TABLE agent_workflow_attempts")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(AGENT_WORKFLOW_ATTEMPTS_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let table_exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_workflow_attempts'",
    )
    .fetch_one(&reopened.pool)
    .await
    .unwrap();
    assert_eq!(table_exists, 1);
    assert!(reopened
        .schema_migrations()
        .await
        .unwrap()
        .contains(&AGENT_WORKFLOW_ATTEMPTS_MIGRATION.to_string()));
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_lineage_migration_is_retry_safe() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_lineage_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("DROP INDEX ix_agent_workflow_attempts_parent")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(AGENT_WORKFLOW_LINEAGE_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let workflow_columns = sqlx::query("PRAGMA table_info(agent_workflows)")
        .fetch_all(&reopened.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    for column in [
        "root_workflow_id",
        "parent_attempt_id",
        "depth",
        "root_limits_json",
    ] {
        assert!(workflow_columns.contains(&column.to_string()));
    }
    let parent_index: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='index' \
         AND name='ix_agent_workflow_attempts_parent'",
    )
    .fetch_one(&reopened.pool)
    .await
    .unwrap();
    assert_eq!(parent_index, 1);
    assert!(reopened
        .schema_migrations()
        .await
        .unwrap()
        .contains(&AGENT_WORKFLOW_LINEAGE_MIGRATION.to_string()));
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn background_agent_completion_is_delivered_and_resumed_exactly_once() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_delivery_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let mut workflow = AgentWorkflow::new("wf", "p", "workspace", "Background batch").unwrap();
    workflow.frame_id = Some("f".into());
    let step =
        AgentWorkflowStep::new("step", "wf", 0, "worker", "worker", "local", "Do work").unwrap();
    store
        .create_agent_workflow_plan(&workflow, &[step.clone()])
        .await
        .unwrap();
    assert!(store
        .approve_agent_workflow_plan("wf", workflow.version)
        .await
        .unwrap());

    let delivery = store
        .create_agent_workflow_delivery("wf", true)
        .await
        .unwrap();
    assert_eq!(delivery.generation, 1);
    assert_eq!(delivery.resume_status, "pending");
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    let mut attempt =
        AgentWorkflowAttempt::queued("attempt-1", "wf", &step.id, 1, "request-1", "local", "{}")
            .unwrap();
    store.create_agent_workflow_attempt(&attempt).await.unwrap();
    attempt.status = AgentWorkflowAttemptStatus::Running;
    attempt.started_at = Some(1);
    assert!(store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Queued)
        .await
        .unwrap());
    attempt.status = AgentWorkflowAttemptStatus::Failed;
    attempt.error = Some("failed once".into());
    attempt.finished_at = Some(2);
    assert!(store
        .update_agent_workflow_attempt(&attempt, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Failed,
        )
        .await
        .unwrap());
    let result = serde_json::json!({
        "type": "delegated_batch_completion",
        "workflow_id": "wf",
        "generation": 1,
        "result": {"status": "failed"}
    });
    assert!(store
        .complete_agent_workflow_delivery(&delivery.id, &result.to_string())
        .await
        .unwrap());

    // Simulate an application restart after terminal result persistence but
    // before the owning conversation is updated.
    drop(store);
    let store = Store::open(&tmp).await.unwrap();

    let delivered = store.deliver_agent_workflow_completions("f").await.unwrap();
    assert_eq!(delivered.len(), 1);
    assert!(store
        .deliver_agent_workflow_completions("f")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(store.message_count("f").await.unwrap(), 1);
    let row = sqlx::query("SELECT role,tool_name FROM messages WHERE frame_id='f'")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(row.try_get::<String, _>("role").unwrap(), "internal");
    assert_eq!(
        row.try_get::<String, _>("tool_name").unwrap(),
        AGENT_WORKFLOW_COMPLETION_TOOL
    );
    store
        .create_frame("branch", "p", "OPERON", "m")
        .await
        .unwrap();
    let internal = store.load_messages("f").await.unwrap().remove(0);
    store.append_message("branch", 1, &internal).await.unwrap();
    let branched_role: String =
        sqlx::query_scalar("SELECT role FROM messages WHERE frame_id='branch'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(branched_role, "internal");

    let claimed = store.claim_agent_workflow_auto_resumes("f").await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert!(store
        .claim_agent_workflow_auto_resumes("f")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .finish_agent_workflow_auto_resumes(&[delivery.id.clone()], true, None)
            .await
            .unwrap(),
        1
    );

    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Failed,
            AgentWorkflowStatus::Approved,
        )
        .await
        .unwrap());
    let retry = store
        .create_agent_workflow_delivery("wf", false)
        .await
        .unwrap();
    assert_eq!(retry.generation, 2);
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Approved,
            AgentWorkflowStatus::Running,
        )
        .await
        .unwrap());
    let mut retry_attempt =
        AgentWorkflowAttempt::queued("attempt-2", "wf", &step.id, 2, "request-2", "local", "{}")
            .unwrap();
    store
        .create_agent_workflow_attempt(&retry_attempt)
        .await
        .unwrap();
    retry_attempt.status = AgentWorkflowAttemptStatus::Running;
    retry_attempt.started_at = Some(3);
    assert!(store
        .update_agent_workflow_attempt(&retry_attempt, AgentWorkflowAttemptStatus::Queued)
        .await
        .unwrap());
    retry_attempt.status = AgentWorkflowAttemptStatus::Succeeded;
    retry_attempt.response_json = Some("{}".into());
    retry_attempt.finished_at = Some(4);
    assert!(store
        .update_agent_workflow_attempt(&retry_attempt, AgentWorkflowAttemptStatus::Running)
        .await
        .unwrap());
    assert!(store
        .transition_agent_workflow_status(
            "wf",
            AgentWorkflowStatus::Running,
            AgentWorkflowStatus::Succeeded,
        )
        .await
        .unwrap());
    let retry_result = serde_json::json!({
        "type": "delegated_batch_completion",
        "workflow_id": "wf",
        "generation": 2,
        "result": {"status": "succeeded"}
    });
    assert!(store
        .complete_agent_workflow_delivery(&retry.id, &retry_result.to_string())
        .await
        .unwrap());
    let retry_delivered = store.deliver_agent_workflow_completions("f").await.unwrap();
    assert_eq!(retry_delivered.len(), 1);
    assert_eq!(retry_delivered[0].id, retry.id);
    assert!(store
        .deliver_agent_workflow_completions("f")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(store.message_count("f").await.unwrap(), 2);

    store.truncate_messages("f", 0).await.unwrap();
    let retained_attempts = store.list_agent_workflow_attempts("wf").await.unwrap();
    assert_eq!(retained_attempts.len(), 2);
    assert_eq!(retained_attempts[0].error.as_deref(), Some("failed once"));
    assert!(store.list_agent_workflow_deliveries("wf").await.unwrap()[0]
        .result_json
        .is_some());

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn agent_workflow_delivery_migration_is_retry_safe() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_delivery_migration_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    sqlx::query("DROP TABLE agent_workflow_deliveries")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(AGENT_WORKFLOW_DELIVERIES_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let reopened = Store::open(&tmp).await.unwrap();
    let table_exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_workflow_deliveries'",
    )
    .fetch_one(&reopened.pool)
    .await
    .unwrap();
    assert_eq!(table_exists, 1);
    assert!(reopened
        .schema_migrations()
        .await
        .unwrap()
        .contains(&AGENT_WORKFLOW_DELIVERIES_MIGRATION.to_string()));
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn reserved_background_generation_is_failed_instead_of_resumed_after_restart() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_agent_delivery_prestart_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let mut workflow = AgentWorkflow::new("wf", "p", "workspace", "Background batch").unwrap();
    workflow.frame_id = Some("f".into());
    store
        .create_agent_workflow_plan(&workflow, &[])
        .await
        .unwrap();
    assert!(store
        .approve_agent_workflow_plan("wf", workflow.version)
        .await
        .unwrap());
    store
        .create_agent_workflow_delivery("wf", false)
        .await
        .unwrap();

    assert_eq!(
        store.recover_interrupted_agent_workflows().await.unwrap(),
        (0, 1)
    );
    assert_eq!(
        store
            .get_agent_workflow("wf")
            .await
            .unwrap()
            .unwrap()
            .status,
        AgentWorkflowStatus::Failed
    );
    assert_eq!(
        store
            .list_incomplete_agent_workflow_deliveries()
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store.recover_interrupted_agent_workflows().await.unwrap(),
        (0, 0)
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn migrate_adds_execution_context_table_on_legacy_db() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_context_legacy_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    {
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", tmp.display()))
            .unwrap()
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT, description TEXT, \
             workspace_dir TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE frames (id TEXT PRIMARY KEY, parent_frame_id TEXT, root_frame_id TEXT, \
             agent_name TEXT NOT NULL, status TEXT NOT NULL, project_id TEXT, folder_id TEXT, model TEXT, \
             input_tokens INTEGER, output_tokens INTEGER, created_at INTEGER NOT NULL, \
             updated_at INTEGER NOT NULL, completed_at INTEGER, title TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE messages (id TEXT PRIMARY KEY, frame_id TEXT NOT NULL, seq INTEGER NOT NULL, \
             role TEXT NOT NULL, content TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, \
             reasoning TEXT, ts INTEGER NOT NULL, model_name TEXT, UNIQUE(frame_id, seq))",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    let store = Store::open(&tmp).await.unwrap();
    store
        .upsert_execution_context(&ExecutionContext::new("local", "Local").unwrap())
        .await
        .unwrap();
    assert_eq!(
        store
            .get_execution_context("local")
            .await
            .unwrap()
            .unwrap()
            .kind,
        ExecutionContextKind::Local
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn migrate_adds_ssh_run_control_columns_to_existing_runs() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_run_control_legacy_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    {
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", tmp.display()))
            .unwrap()
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE wisp_schema_migrations (\
             version TEXT PRIMARY KEY, applied_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (applied_at, version) in [
            (1, INITIAL_SCHEMA_MIGRATION),
            (2, CONTROL_PLANE_MIGRATION),
            (3, ARTIFACT_LINEAGE_MIGRATION),
        ] {
            sqlx::query("INSERT INTO wisp_schema_migrations(version,applied_at) VALUES(?,?)")
                .bind(version)
                .bind(applied_at)
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "CREATE TABLE execution_contexts (\
             id TEXT PRIMARY KEY, kind TEXT NOT NULL, label TEXT NOT NULL, \
             config_json TEXT NOT NULL DEFAULT '{}', capabilities_json TEXT NOT NULL DEFAULT '{}', \
             last_probe_at INTEGER, last_probe_status TEXT, last_probe_error TEXT, \
             created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE runs (\
             id TEXT PRIMARY KEY, project_id TEXT NOT NULL, frame_id TEXT, context_id TEXT NOT NULL, \
             title TEXT NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL, command TEXT, script_path TEXT, \
             input_refs_json TEXT NOT NULL DEFAULT '[]', output_specs_json TEXT NOT NULL DEFAULT '[]', \
             created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER, exit_code INTEGER, \
             stdout_tail TEXT, stderr_tail TEXT, remote_workdir TEXT, \
             env_snapshot_json TEXT NOT NULL DEFAULT '{}')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO runs(id,project_id,context_id,title,kind,status,created_at) \
             VALUES('legacy','p','local','Legacy','command','submitted',1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    let store = Store::open(&tmp).await.unwrap();
    let run = store.get_run("legacy").await.unwrap().unwrap();
    assert_eq!(run.status, RunStatus::Submitted);
    assert!(run.remote_handle_json.is_none());
    assert!(run.timeout_secs.is_none());
    assert!(run.last_polled_at.is_none());
    assert!(run.last_poll_error.is_none());
    assert_eq!(run.progress_json, "{}");
    assert!(store
        .schema_migrations()
        .await
        .unwrap()
        .contains(&SSH_RUN_CONTROL_MIGRATION.to_string()));
    assert!(store
        .schema_migrations()
        .await
        .unwrap()
        .contains(&RUN_PROGRESS_MIGRATION.to_string()));

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn run_manager_roundtrip_and_lifecycle() {
    let tmp = std::env::temp_dir().join(format!("wisp_store_runs_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .upsert_execution_context(&ExecutionContext::new("local", "Local").unwrap())
        .await
        .unwrap();

    let mut run = RunRecord::new("r1", "p", "local", "QC", "command");
    run.frame_id = Some("f1".into());
    run.command = Some("python qc.py".into());
    run.input_refs_json = r#"["data/raw/counts.tsv"]"#.into();
    run.output_specs_json = r#"[{"glob":"results/*.tsv","kind":"table"}]"#.into();
    run.timeout_secs = Some(900);
    run.progress_json = serde_json::to_string(&RunProgress {
        indeterminate: false,
        phase: "uploading".into(),
        direction: "upload".into(),
        completed_bytes: 512,
        total_bytes: 1024,
        files_completed: 0,
        files_total: 1,
        current_file: Some("counts.tsv".into()),
        bytes_per_second: Some(256),
        eta_seconds: Some(2),
        updated_at: 1,
    })
    .unwrap();
    store.create_run(&run).await.unwrap();

    let got = store.get_run("r1").await.unwrap().unwrap();
    assert_eq!(got.status, RunStatus::Draft);
    assert_eq!(got.command.as_deref(), Some("python qc.py"));
    assert_eq!(got.input_refs_json, r#"["data/raw/counts.tsv"]"#);
    assert_eq!(got.timeout_secs, Some(900));
    let progress: RunProgress = serde_json::from_str(&got.progress_json).unwrap();
    assert_eq!(progress.completed_bytes, 512);

    assert!(store
        .activate_run_lifecycle("r1", RunStatus::Submitted, "roundtrip-owner", 60)
        .await
        .unwrap());
    assert!(store
        .set_run_remote_handle_owned(
            "r1",
            "roundtrip-owner",
            r#"{"kind":"ssh_direct","pid":42,"start_time":7}"#,
            "/scratch/wisp/r1",
        )
        .await
        .unwrap());
    assert!(store
        .transition_run_to_running_owned("r1", "roundtrip-owner")
        .await
        .unwrap());
    assert!(store
        .record_run_poll_owned(
            "r1",
            "roundtrip-owner",
            Some("ok stdout"),
            None,
            Some("temporary error"),
        )
        .await
        .unwrap());
    assert!(store
        .record_run_poll_owned("r1", "roundtrip-owner", None, Some("warn stderr"), None,)
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("r1", "roundtrip-owner", RunStatus::Succeeded, Some(0),)
        .await
        .unwrap());

    let finished = store.get_run("r1").await.unwrap().unwrap();
    assert_eq!(finished.status, RunStatus::Succeeded);
    assert_eq!(finished.exit_code, Some(0));
    assert_eq!(finished.stdout_tail.as_deref(), Some("ok stdout"));
    assert_eq!(finished.stderr_tail.as_deref(), Some("warn stderr"));
    assert_eq!(
        finished.remote_handle_json.as_deref(),
        Some(r#"{"kind":"ssh_direct","pid":42,"start_time":7}"#)
    );
    assert_eq!(finished.remote_workdir.as_deref(), Some("/scratch/wisp/r1"));
    assert_eq!(finished.timeout_secs, Some(900));
    assert!(finished.last_polled_at.is_some());
    assert!(finished.last_poll_error.is_none());
    assert!(finished.started_at.is_some());
    assert!(finished.ended_at.is_some());

    let runs = store.list_runs_by_project("p").await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, "r1");

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn run_poll_summaries_omit_large_detail_payloads() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_run_summaries_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    let mut run = RunRecord::new("large", "p", "local", "Large", "command");
    run.command = Some(format!("SECRET_COMMAND{}", "c".repeat(32 * 1024)));
    run.stdout_tail = Some("x".repeat(64 * 1024));
    run.stderr_tail = Some("y".repeat(64 * 1024));
    run.env_snapshot_json = format!(r#"{{"SECRET_ENV":"{}"}}"#, "e".repeat(32 * 1024));
    store.create_run(&run).await.unwrap();

    let summaries = store
        .list_run_summaries_in_scope(&StateScope::mainline("p"))
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].id, "large");
    let json = serde_json::to_string(&summaries).unwrap();
    assert!(!json.contains("SECRET_COMMAND"));
    assert!(!json.contains("SECRET_ENV"));
    assert!(
        json.len() < 5_000,
        "summary payload was {} bytes",
        json.len()
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn run_can_cancel_then_time_out() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_run_cancel_timeout_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store
        .create_run(&RunRecord::new("r1", "p", "local", "Remote", "command"))
        .await
        .unwrap();

    assert!(store
        .activate_run_lifecycle("r1", RunStatus::Submitted, "cancel-owner", 60)
        .await
        .unwrap());
    assert!(store.request_run_cancellation("r1").await.unwrap());
    assert_eq!(
        store.get_run("r1").await.unwrap().unwrap().status,
        RunStatus::Cancelling
    );
    assert!(store
        .finish_active_run_owned("r1", "cancel-owner", RunStatus::TimedOut, None)
        .await
        .unwrap());
    assert_eq!(
        store.get_run("r1").await.unwrap().unwrap().status,
        RunStatus::TimedOut
    );
    assert_eq!(
        serde_json::to_string(&RunStatus::TimedOut).unwrap(),
        r#""timed_out""#
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn conditional_terminal_update_does_not_overwrite_winner() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_run_terminal_race_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for id in ["submitted", "running", "cancelling", "draft"] {
        store
            .create_run(&RunRecord::new(id, "p", "local", id, "command"))
            .await
            .unwrap();
    }
    for (id, status) in [
        ("submitted", RunStatus::Submitted),
        ("running", RunStatus::Running),
        ("cancelling", RunStatus::Running),
    ] {
        assert!(store
            .activate_run_lifecycle(id, status, "race-owner", 60)
            .await
            .unwrap());
    }
    assert!(store.request_run_cancellation("cancelling").await.unwrap());

    let active = store.list_active_runs().await.unwrap();
    assert_eq!(active.len(), 3);
    assert!(active.iter().any(|run| run.status == RunStatus::Cancelling));
    assert!(store
        .mark_run_lost_owned("running", "race-owner")
        .await
        .unwrap());
    assert!(!store
        .mark_run_lost_owned("running", "race-owner")
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("cancelling", "race-owner", RunStatus::Cancelled, None,)
        .await
        .unwrap());
    assert!(!store
        .finish_active_run_owned("cancelling", "race-owner", RunStatus::TimedOut, None,)
        .await
        .unwrap());
    assert!(!store
        .finish_active_run_owned("draft", "race-owner", RunStatus::Failed, Some(1))
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("submitted", "race-owner", RunStatus::Succeeded, Some(0),)
        .await
        .unwrap());
    assert_eq!(
        store.get_run("cancelling").await.unwrap().unwrap().status,
        RunStatus::Cancelled
    );
    assert!(store
        .finish_active_run_owned("draft", "race-owner", RunStatus::Running, None)
        .await
        .is_err());

    let lease_run = RunRecord::new("lease", "p", "ssh:gpu", "lease", "ssh_direct");
    store.create_run(&lease_run).await.unwrap();
    assert!(store
        .activate_run_lifecycle("lease", RunStatus::Submitted, "owner-a", 30)
        .await
        .unwrap());
    assert!(!store
        .claim_run_lifecycle("lease", "owner-b", 30)
        .await
        .unwrap());
    assert!(!store
        .record_run_poll_owned("lease", "owner-b", None, None, Some("stale"))
        .await
        .unwrap());
    let progress = RunProgress {
        indeterminate: false,
        phase: "uploading".into(),
        direction: "upload".into(),
        completed_bytes: 4,
        total_bytes: 8,
        files_completed: 0,
        files_total: 1,
        current_file: Some("input.dat".into()),
        bytes_per_second: Some(2),
        eta_seconds: Some(2),
        updated_at: chrono::Utc::now().timestamp(),
    };
    assert!(!store
        .update_run_progress_owned("lease", "owner-b", &progress)
        .await
        .unwrap());
    assert!(store
        .update_run_progress_owned("lease", "owner-a", &progress)
        .await
        .unwrap());
    assert!(store
        .get_run("lease")
        .await
        .unwrap()
        .unwrap()
        .progress_json
        .contains("input.dat"));
    assert!(!store
        .finish_active_run_owned("lease", "owner-b", RunStatus::Cancelled, None)
        .await
        .unwrap());
    assert!(store
        .finish_active_run_owned("lease", "owner-a", RunStatus::Cancelled, None)
        .await
        .unwrap());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn research_graph_links_research_objects() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_research_graph_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f1", "p", "OPERON", "m").await.unwrap();
    store
        .upsert_execution_context(&ExecutionContext::new("local", "Local").unwrap())
        .await
        .unwrap();
    store
        .create_run(&RunRecord::new(
            "run-1",
            "p",
            "local",
            "Differential expression",
            "command",
        ))
        .await
        .unwrap();
    store
        .save_artifact(
            "art-1",
            "p",
            "f1",
            "volcano.png",
            "image/png",
            "figures/volcano.png",
        )
        .await
        .unwrap();
    store
        .save_run_artifact_link("run-art-1", "run-1", "art-1", "figure")
        .await
        .unwrap();

    for node in [
        ResearchNode::new("data-1", "p", ResearchNodeKind::DataAsset, "Counts matrix"),
        ResearchNode::new(
            "paper-1",
            "p",
            ResearchNodeKind::Paper,
            "Kinase screen paper",
        ),
        ResearchNode::new(
            "decision-1",
            "p",
            ResearchNodeKind::Decision,
            "Use FDR 0.05",
        ),
    ] {
        let node = node.unwrap();
        store.save_research_node(&node).await.unwrap();
    }

    for edge in [
        ResearchEdge::new("edge-1", "p", "data-1", "run:run-1", "input_to"),
        ResearchEdge::new("edge-3", "p", "paper-1", "decision-1", "supports"),
        ResearchEdge::new("edge-4", "p", "decision-1", "run:run-1", "sets_parameter"),
    ] {
        store.save_research_edge(&edge.unwrap()).await.unwrap();
    }

    let graph = store.research_graph("p").await.unwrap();
    assert_eq!(graph.nodes.len(), 5);
    assert_eq!(graph.edges.len(), 4);
    assert!(graph.edges.iter().any(|e| e.source_id == "run:run-1"
        && e.target_id == "artifact:art-1"
        && e.relation == "produced"));

    let scope = StateScope::mainline("p");
    let outputs = store
        .context_run_artifacts(&scope, "local", None)
        .await
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].artifact_id, "art-1");
    assert_eq!(outputs[0].reader_session, "f1");
    assert_eq!(outputs[0].filename, "volcano.png");
    store
        .create_frame("sibling", "p", "OPERON", "m")
        .await
        .unwrap();
    assert_eq!(
        store
            .context_run_artifacts(&scope, "local", Some("sibling"))
            .await
            .unwrap()[0]
            .reader_session,
        "sibling"
    );
    assert!(store
        .context_run_artifacts(&scope, "ssh:elsewhere", None)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .context_run_artifacts(
            &StateScope::exploration("p", "private"),
            "local",
            Some("f1")
        )
        .await
        .unwrap()
        .is_empty());

    let papers = store
        .list_research_nodes("p", Some(ResearchNodeKind::Paper))
        .await
        .unwrap();
    assert_eq!(papers.len(), 1);
    assert_eq!(papers[0].title, "Kinase screen paper");

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn artifacts_keep_version_lineage() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_artifact_versions_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();

    let first = store
        .save_artifact("a", "p", "f", "report.md", "text/markdown", "reports/v1.md")
        .await
        .unwrap();
    let second = store
        .save_artifact("a", "p", "f", "report.md", "text/markdown", "reports/v2.md")
        .await
        .unwrap();
    let latest = store.get_artifact_version(&second).await.unwrap().unwrap();
    let original = store.get_artifact_version(&first).await.unwrap().unwrap();
    assert_eq!(latest.version_number, 2);
    assert_eq!(latest.parent_version_id.as_deref(), Some(first.as_str()));
    assert_eq!(latest.storage_path, "reports/v2.md");
    assert_eq!(original.version_number, 1);

    assert!(store
        .relocate_artifact_storage("a", "durable/isolated-report.md")
        .await
        .unwrap());
    assert!(!store
        .relocate_artifact_storage("missing", "unused")
        .await
        .unwrap());
    assert_eq!(
        store.get_artifact("a").await.unwrap().unwrap().2,
        "durable/isolated-report.md"
    );
    assert_eq!(
        store
            .get_artifact_version(&second)
            .await
            .unwrap()
            .unwrap()
            .storage_path,
        "durable/isolated-report.md"
    );
    assert_eq!(
        store
            .get_artifact_version(&first)
            .await
            .unwrap()
            .unwrap()
            .storage_path,
        "reports/v1.md"
    );

    let graph = store.research_graph("p").await.unwrap();
    assert!(graph
        .nodes
        .iter()
        .any(|node| node.id == "artifact:a" && node.ref_id.as_deref() == Some("a")));

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn publication_revisions_clone_exact_evidence_and_freeze_history() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_domain_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    for (project, frame) in [("p", "f"), ("other", "other-frame")] {
        store.create_project(project, project, "").await.unwrap();
        store
            .create_frame(frame, project, "OPERON", "m")
            .await
            .unwrap();
    }
    store
        .create_run(&RunRecord::new("run", "p", "local", "Analysis", "command"))
        .await
        .unwrap();
    store
        .create_run(&RunRecord::new(
            "other-run",
            "other",
            "local",
            "Other",
            "command",
        ))
        .await
        .unwrap();

    let artifact_id = logical_artifact_id("p", "figure:main");
    let mut versions = Vec::new();
    for (checksum, storage) in [
        ("a".repeat(64), "snapshots/v1.png"),
        ("b".repeat(64), "snapshots/v2.png"),
    ] {
        versions.push(
            store
                .save_artifact_version(&ArtifactVersionDraft {
                    version_id: None,
                    artifact_id: artifact_id.clone(),
                    project_id: "p".into(),
                    root_frame_id: "f".into(),
                    filename: "main.png".into(),
                    content_type: "image/png".into(),
                    storage_path: storage.into(),
                    logical_key: Some("figure:main".into()),
                    size_bytes: Some(8),
                    checksum: Some(checksum),
                    producing_run_id: Some("run".into()),
                    env_snapshot_hash: None,
                    materialization: ArtifactMaterialization::Snapshot,
                    capture_timing: ArtifactCaptureTiming::AtCreation,
                })
                .await
                .unwrap(),
        );
    }
    let other_version = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: "other-artifact".into(),
            project_id: "other".into(),
            root_frame_id: "other-frame".into(),
            filename: "other.png".into(),
            content_type: "image/png".into(),
            storage_path: "other.png".into(),
            logical_key: Some("figure:other".into()),
            size_bytes: Some(1),
            checksum: Some("c".repeat(64)),
            producing_run_id: Some("other-run".into()),
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();

    store
        .create_publication("publication", "p", "T cell paper", "Evidence test")
        .await
        .unwrap();
    let revision = store
        .create_publication_revision("revision-1", "publication", None, "Submission v1")
        .await
        .unwrap();
    assert_eq!(revision.revision_number, 1);
    for (id, parent, kind, title, ordinal) in [
        ("section", None, PublicationItemKind::Section, "Results", 0),
        (
            "claim",
            Some("section"),
            PublicationItemKind::Claim,
            "Exhaustion increases",
            0,
        ),
        (
            "figure",
            Some("section"),
            PublicationItemKind::Figure,
            "Figure 2B",
            1,
        ),
        (
            "methods",
            Some("section"),
            PublicationItemKind::Methods,
            "Differential analysis",
            2,
        ),
    ] {
        store
            .save_publication_item(&PublicationItem {
                id: id.into(),
                revision_id: "revision-1".into(),
                parent_item_id: parent.map(str::to_string),
                kind,
                title: title.into(),
                content: String::new(),
                ordinal,
                metadata_json: "{}".into(),
                created_at: 0,
                updated_at: 0,
            })
            .await
            .unwrap();
    }
    store
        .save_publication_item_link(&PublicationItemLink {
            id: "supports".into(),
            revision_id: "revision-1".into(),
            source_item_id: "figure".into(),
            target_item_id: "claim".into(),
            relation: "supports".into(),
            created_at: 1,
        })
        .await
        .unwrap();
    for binding in [
        EvidenceBindingDraft {
            id: "binding-old".into(),
            revision_id: "revision-1".into(),
            item_id: Some("figure".into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: versions[0].clone(),
            purpose: "Figure 2B".into(),
            supported_claim_item_id: Some("claim".into()),
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Public,
        },
        EvidenceBindingDraft {
            id: "binding-new".into(),
            revision_id: "revision-1".into(),
            item_id: Some("figure".into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: versions[1].clone(),
            purpose: "Updated Figure 2B".into(),
            supported_claim_item_id: Some("claim".into()),
            selection_state: EvidenceSelectionState::Candidate,
            visibility: EvidenceVisibility::Public,
        },
        EvidenceBindingDraft {
            id: "binding-run".into(),
            revision_id: "revision-1".into(),
            item_id: Some("methods".into()),
            source_kind: EvidenceSourceKind::Run,
            source_id: "run".into(),
            purpose: "Methods execution".into(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Restricted,
        },
    ] {
        store.save_evidence_binding(&binding).await.unwrap();
    }
    assert!(store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: "cross-project".into(),
            revision_id: "revision-1".into(),
            item_id: Some("figure".into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: other_version.clone(),
            purpose: String::new(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Candidate,
            visibility: EvidenceVisibility::Private,
        })
        .await
        .is_err());
    assert!(sqlx::query(
        "INSERT INTO evidence_bindings(\
               id,revision_id,source_kind,source_id,artifact_version_id,purpose,\
               source_snapshot_json,created_at,updated_at\
             ) VALUES('raw-cross-project','revision-1','artifact_version',?,?,'','{}',1,1)",
    )
    .bind(&other_version)
    .bind(&other_version)
    .execute(&store.pool)
    .await
    .is_err());
    store
        .save_evidence_review(&EvidenceReview {
            id: "review".into(),
            binding_id: "binding-old".into(),
            reviewer: "alice".into(),
            method: "manual_traceability".into(),
            verified_at: 10,
            environment_json: "{}".into(),
            comparator_json: r#"{"kind":"visual"}"#.into(),
            tolerance_json: "{}".into(),
            result: "passed".into(),
            report_json: r#"{"note":"checked"}"#.into(),
            created_at: 10,
        })
        .await
        .unwrap();
    store
        .update_evidence_binding_selection(
            "binding-old",
            EvidenceSelectionState::Selected,
            EvidenceVisibility::Public,
        )
        .await
        .unwrap();
    let reviewed_binding = store
        .get_evidence_binding("binding-old")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reviewed_binding.review_state, EvidenceReviewState::Reviewed);
    assert_eq!(
        reviewed_binding.reproduction_state,
        EvidenceReproductionState::NotRun
    );
    store
        .save_evidence_supersession(&EvidenceSupersession {
            id: "supersession".into(),
            revision_id: "revision-1".into(),
            old_binding_id: "binding-old".into(),
            new_binding_id: "binding-new".into(),
            reason: "Updated analysis".into(),
            created_at: 11,
        })
        .await
        .unwrap();
    store
        .save_publication_waiver(&PublicationWaiver {
            id: "waiver".into(),
            revision_id: "revision-1".into(),
            finding_code: "restricted-input".into(),
            author: "alice".into(),
            reason: "DUA requires manifest-only disclosure".into(),
            created_at: 12,
        })
        .await
        .unwrap();

    let clone = store
        .clone_publication_revision("revision-1", "revision-2", "Revision v2")
        .await
        .unwrap();
    assert_eq!(clone.parent_revision_id.as_deref(), Some("revision-1"));
    assert_eq!(clone.state, PublicationRevisionState::Draft);
    assert_eq!(
        store
            .list_publication_items("revision-2")
            .await
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        store
            .list_publication_item_links("revision-2")
            .await
            .unwrap()
            .len(),
        1
    );
    let cloned_bindings = store.list_evidence_bindings("revision-2").await.unwrap();
    assert_eq!(cloned_bindings.len(), 3);
    assert!(cloned_bindings.iter().all(|binding| {
        binding.id != "binding-old" && binding.id != "binding-new" && binding.id != "binding-run"
    }));
    let cloned_old = cloned_bindings
        .iter()
        .find(|binding| binding.source_id == versions[0])
        .unwrap();
    let cloned_new = cloned_bindings
        .iter()
        .find(|binding| binding.source_id == versions[1])
        .unwrap();
    assert_eq!(
        cloned_old.source_snapshot_json,
        reviewed_binding.source_snapshot_json
    );
    assert_eq!(
        store
            .list_evidence_reviews(&cloned_old.id)
            .await
            .unwrap()
            .len(),
        1
    );
    let cloned_supersession = store
        .list_evidence_supersessions("revision-2")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(cloned_supersession.old_binding_id, cloned_old.id);
    assert_eq!(cloned_supersession.new_binding_id, cloned_new.id);
    assert_eq!(
        store
            .list_publication_waivers("revision-2")
            .await
            .unwrap()
            .len(),
        1
    );

    let third_version = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id,
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "main.png".into(),
            content_type: "image/png".into(),
            storage_path: "snapshots/v3.png".into(),
            logical_key: Some("figure:main".into()),
            size_bytes: Some(8),
            checksum: Some("d".repeat(64)),
            producing_run_id: Some("run".into()),
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    let cloned_figure = store
        .list_publication_items("revision-2")
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.kind == PublicationItemKind::Figure)
        .unwrap();
    let clone_third = store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: "clone-third".into(),
            revision_id: "revision-2".into(),
            item_id: Some(cloned_figure.id.clone()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: third_version.clone(),
            purpose: "Revision-only replacement".into(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Public,
        })
        .await
        .unwrap();
    store
        .save_evidence_supersession(&EvidenceSupersession {
            id: "clone-supersession-update".into(),
            revision_id: "revision-2".into(),
            old_binding_id: cloned_old.id.clone(),
            new_binding_id: clone_third.id,
            reason: "Revision-only update".into(),
            created_at: 13,
        })
        .await
        .unwrap();
    assert_eq!(
        store
            .list_evidence_supersessions("revision-1")
            .await
            .unwrap()[0]
            .new_binding_id,
        "binding-new"
    );
    assert_eq!(
        store
            .get_evidence_binding("binding-old")
            .await
            .unwrap()
            .unwrap()
            .source_id,
        versions[0]
    );

    let cloned_link_id = store
        .list_publication_item_links("revision-2")
        .await
        .unwrap()[0]
        .id
        .clone();
    store
        .delete_publication_item_link(&cloned_link_id)
        .await
        .unwrap();
    assert!(store
        .list_publication_item_links("revision-2")
        .await
        .unwrap()
        .is_empty());
    store
        .save_publication_item(&PublicationItem {
            id: "temporary-supplement".into(),
            revision_id: "revision-2".into(),
            parent_item_id: Some(cloned_figure.id),
            kind: PublicationItemKind::Supplement,
            title: "Temporary supplement".into(),
            content: String::new(),
            ordinal: 0,
            metadata_json: "{}".into(),
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();
    store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: "temporary-binding".into(),
            revision_id: "revision-2".into(),
            item_id: Some("temporary-supplement".into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: versions[0].clone(),
            purpose: "Temporary evidence".into(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Candidate,
            visibility: EvidenceVisibility::Private,
        })
        .await
        .unwrap();
    assert!(store
        .research_graph("p")
        .await
        .unwrap()
        .edges
        .iter()
        .any(|edge| edge.id == "publication-evidence:temporary-binding"));
    store
        .delete_publication_item("temporary-supplement")
        .await
        .unwrap();
    assert!(store
        .get_evidence_binding("temporary-binding")
        .await
        .unwrap()
        .is_none());
    assert!(!store
        .research_graph("p")
        .await
        .unwrap()
        .edges
        .iter()
        .any(|edge| edge.id == "publication-evidence:temporary-binding"));

    sqlx::query("UPDATE publication_revisions SET state='freezing' WHERE id='revision-2'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store
        .clone_publication_revision("revision-2", "invalid-clone", "Invalid")
        .await
        .is_err());
    sqlx::query("UPDATE publication_revisions SET state='draft' WHERE id='revision-2'")
        .execute(&store.pool)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE publication_revisions SET state='frozen',manifest_json='{}',\
         manifest_sha256=?,frozen_at=20,updated_at=20 WHERE id='revision-1'",
    )
    .bind("e".repeat(64))
    .execute(&store.pool)
    .await
    .unwrap();
    assert!(store
        .update_draft_publication_revision("revision-1", "mutated")
        .await
        .is_err());
    assert!(store
        .update_evidence_binding_selection(
            "binding-old",
            EvidenceSelectionState::Rejected,
            EvidenceVisibility::Private,
        )
        .await
        .is_err());
    assert!(
        sqlx::query("UPDATE publication_items SET title='mutated' WHERE id='figure'")
            .execute(&store.pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM evidence_bindings WHERE id='binding-old'")
            .execute(&store.pool)
            .await
            .is_err()
    );
    assert!(store
        .delete_draft_publication_revision("revision-1")
        .await
        .is_err());
    assert!(store.delete_publication("publication").await.is_err());

    let graph = store.research_graph("p").await.unwrap();
    assert!(graph
        .nodes
        .iter()
        .any(|node| node.id == "publication:publication"));
    assert!(graph
        .edges
        .iter()
        .any(|edge| edge.id == "publication-evidence:binding-old"));
    let drift = store
        .list_publication_evidence_drift("revision-1")
        .await
        .unwrap();
    let old_binding_drift = drift
        .iter()
        .find(|entry| entry.binding_id == "binding-old")
        .unwrap();
    assert!(old_binding_drift.has_drift);
    assert_eq!(old_binding_drift.bound_version_id, versions[0]);
    assert_eq!(old_binding_drift.latest_version_id, third_version);
    assert!(sqlx::query("DELETE FROM artifact_versions WHERE id=?")
        .bind(&versions[0])
        .execute(&store.pool)
        .await
        .is_err());
    store
        .publish_publication_revision("revision-1")
        .await
        .unwrap();
    assert_eq!(
        store
            .get_publication_revision("revision-1")
            .await
            .unwrap()
            .unwrap()
            .state,
        PublicationRevisionState::Published
    );
    store.delete_session("f", "p").await.unwrap();
    assert!(store
        .get_artifact_version(&versions[0])
        .await
        .unwrap()
        .is_some());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn fine_grained_publication_evidence_keeps_immutable_source_snapshots() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_fine_evidence_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("prefix evidence suffix"))
        .await
        .unwrap();
    let mut assistant = Message::assistant("");
    assistant.tool_calls.push(wisp_llm::ToolCall {
        id: "call-1".into(),
        kind: "function".into(),
        function: wisp_llm::FunctionCall {
            name: "read".into(),
            arguments: r#"{"path":"result.txt"}"#.into(),
        },
    });
    store.append_message("f", 2, &assistant).await.unwrap();
    store
        .append_message("f", 3, &Message::tool("call-1", "read", "stable result"))
        .await
        .unwrap();
    store
        .insert_execution_log(&ExecLog {
            id: "execution-1".into(),
            frame_id: "f".into(),
            cell_index: 0,
            tool: "python".into(),
            language: "python".into(),
            source: "print('stable')".into(),
            stdout: "stable\n".into(),
            stderr: String::new(),
            exit_status: "ok".into(),
            wall_s: Some(0.1),
            files_written: vec!["result.txt".into()],
            files_read: vec![],
            env_hash: Some("environment".into()),
        })
        .await
        .unwrap();
    store
        .save_external_resource(&ExternalResource {
            id: "dataset-1".into(),
            project_id: "p".into(),
            kind: "dataset".into(),
            uri: "doi:10.0000/example".into(),
            version: Some("v1".into()),
            checksum: Some("a".repeat(64)),
            size_bytes: Some(42),
            license: Some("CC-BY-4.0".into()),
            visibility: "public".into(),
            access_instructions: Some("Resolve the DOI".into()),
            accessed_at: Some(1),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .create_publication("publication", "p", "Paper", "")
        .await
        .unwrap();
    store
        .create_publication_revision("revision", "publication", None, "Submission")
        .await
        .unwrap();
    store
        .save_publication_item(&PublicationItem {
            id: "item".into(),
            revision_id: "revision".into(),
            parent_item_id: None,
            kind: PublicationItemKind::Methods,
            title: "Methods".into(),
            content: String::new(),
            ordinal: 0,
            metadata_json: "{}".into(),
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();

    let message_locator = canonical_json(&serde_json::json!({
        "byte_end": 15,
        "byte_start": 7,
        "frame_id": "f",
        "message_seq": 1,
    }));
    let tool_locator = canonical_json(&serde_json::json!({
        "frame_id": "f",
        "message_seq": 2,
        "tool_call_id": "call-1",
    }));
    for (id, kind, source_id) in [
        (
            "message-binding",
            EvidenceSourceKind::MessageSpan,
            message_locator.as_str(),
        ),
        (
            "tool-binding",
            EvidenceSourceKind::ToolCall,
            tool_locator.as_str(),
        ),
        (
            "execution-binding",
            EvidenceSourceKind::ExecutionLog,
            "execution-1",
        ),
        ("code-binding", EvidenceSourceKind::CodeCell, "execution-1"),
        (
            "external-binding",
            EvidenceSourceKind::ExternalResource,
            "dataset-1",
        ),
    ] {
        store
            .save_evidence_binding(&EvidenceBindingDraft {
                id: id.into(),
                revision_id: "revision".into(),
                item_id: Some("item".into()),
                source_kind: kind,
                source_id: source_id.into(),
                purpose: "Exact source".into(),
                supported_claim_item_id: None,
                selection_state: EvidenceSelectionState::Selected,
                visibility: EvidenceVisibility::Private,
            })
            .await
            .unwrap();
    }

    let before = store
        .list_evidence_bindings("revision")
        .await
        .unwrap()
        .into_iter()
        .map(|binding| (binding.id, binding.source_snapshot_json))
        .collect::<std::collections::BTreeMap<_, _>>();
    for snapshot in before.values() {
        let value: serde_json::Value = serde_json::from_str(snapshot).unwrap();
        let anchor = value.get("anchor").unwrap();
        assert_eq!(
            value["anchor_sha256"],
            canonical_json_sha256(anchor).1.as_str()
        );
    }
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&before["message-binding"]).unwrap()["anchor"]
            ["text_snapshot"],
        "evidence"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&before["tool-binding"]).unwrap()["anchor"]
            ["result"],
        "stable result"
    );

    store.delete_session("f", "p").await.unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM frames WHERE id='f')")
            .fetch_one(&store.pool)
            .await
            .unwrap()
    );
    let after = store
        .list_evidence_bindings("revision")
        .await
        .unwrap()
        .into_iter()
        .map(|binding| (binding.id, binding.source_snapshot_json))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(after, before);
    assert!(store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: "new-message-binding".into(),
            revision_id: "revision".into(),
            item_id: Some("item".into()),
            source_kind: EvidenceSourceKind::MessageSpan,
            source_id: message_locator,
            purpose: String::new(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Private,
        })
        .await
        .is_err());

    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn publication_freeze_commit_rolls_back_all_late_captures_on_failure() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_freeze_atomic_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let old_version_id = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: Some("version-old".into()),
            artifact_id: "artifact".into(),
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "result.txt".into(),
            content_type: "text/plain".into(),
            storage_path: "result.txt".into(),
            logical_key: Some("result".into()),
            size_bytes: None,
            checksum: None,
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Reference,
            capture_timing: ArtifactCaptureTiming::Unknown,
        })
        .await
        .unwrap();
    store
        .create_publication("publication", "p", "Paper", "")
        .await
        .unwrap();
    store
        .create_publication_revision("revision", "publication", None, "Submission")
        .await
        .unwrap();
    store
        .save_publication_item(&PublicationItem {
            id: "supplement".into(),
            revision_id: "revision".into(),
            parent_item_id: None,
            kind: PublicationItemKind::Supplement,
            title: "Supplement".into(),
            content: String::new(),
            ordinal: 0,
            metadata_json: "{}".into(),
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();
    store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: "binding".into(),
            revision_id: "revision".into(),
            item_id: Some("supplement".into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: old_version_id.clone(),
            purpose: "Supplement bytes".into(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Public,
        })
        .await
        .unwrap();

    let policy = PublicationFreezePolicy {
        phi_pii_reviewed: true,
        redistribution_reviewed: true,
        ..PublicationFreezePolicy::default()
    };
    store
        .begin_publication_freeze("revision", "attempt", &policy)
        .await
        .unwrap();
    let policy_value = serde_json::to_value(&policy).unwrap();
    let (manifest_json, manifest_sha256) = canonical_json_sha256(&serde_json::json!({
        "blockers": [],
        "capability_level": "archived",
        "omissions": [],
        "policy": policy_value.clone(),
        "publication_revision_id": "revision",
        "schema_version": 1,
        "target_visibility": "public",
        "warnings": [],
    }));
    let readiness = PublicationReadiness {
        revision_id: "revision".into(),
        target_visibility: EvidenceVisibility::Public,
        capability_level: PublicationCapabilityLevel::Archived,
        blockers: Vec::new(),
        warnings: Vec::new(),
        omissions: Vec::new(),
        manifest_json,
        manifest_sha256,
        can_freeze: true,
    };
    let capture = |new_version_id: &str, checksum: &str| PublicationLateCapture {
        binding_ids: vec!["binding".into()],
        old_version_id: old_version_id.clone(),
        new_version_id: new_version_id.into(),
        artifact_id: "artifact".into(),
        expected_latest_version_id: Some(old_version_id.clone()),
        version_number: 2,
        content_type: "text/plain".into(),
        storage_path: format!(".wisp/artifacts/sha256/{checksum}"),
        size_bytes: 4,
        checksum: checksum.into(),
        materialization: ArtifactMaterialization::Snapshot,
        source_snapshot_json: canonical_json(&serde_json::json!({
            "capture_timing": "late",
            "historical_content_verified": false,
            "sha256": checksum,
        })),
    };
    let commit = PublicationFreezeCommit {
        revision_id: "revision".into(),
        attempt_id: "attempt".into(),
        policy_json: canonical_json(&policy_value),
        readiness,
        late_captures: vec![
            capture("version-capture-a", &"a".repeat(64)),
            capture("version-capture-b", &"b".repeat(64)),
        ],
    };

    assert!(store.commit_publication_freeze(&commit).await.is_err());
    for version_id in ["version-capture-a", "version-capture-b"] {
        assert!(store
            .get_artifact_version(version_id)
            .await
            .unwrap()
            .is_none());
    }
    assert_eq!(
        store
            .get_evidence_binding("binding")
            .await
            .unwrap()
            .unwrap()
            .source_id,
        old_version_id
    );
    assert_eq!(
        store
            .get_publication_revision("revision")
            .await
            .unwrap()
            .unwrap()
            .state,
        PublicationRevisionState::Freezing
    );
    let attempts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM publication_freeze_attempts WHERE id='attempt'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(attempts, 1);
    assert!(store
        .get_publication_readiness_report("revision")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .abort_publication_freeze("revision", "attempt")
        .await
        .unwrap());
    store
        .begin_publication_freeze("revision", "interrupted", &policy)
        .await
        .unwrap();
    assert_eq!(
        store
            .recover_stale_publication_freezes(i64::MAX)
            .await
            .unwrap(),
        ["revision"]
    );
    assert_eq!(
        store
            .get_publication_revision("revision")
            .await
            .unwrap()
            .unwrap()
            .state,
        PublicationRevisionState::Draft
    );

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn runs_bind_exact_artifact_versions_code_and_environment() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_exact_run_lineage_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .create_run(&RunRecord::new("run", "p", "local", "Analysis", "command"))
        .await
        .unwrap();

    let input_key = "path:data/input.csv";
    let input_artifact = logical_artifact_id("p", input_key);
    let input_version = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: input_artifact,
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "input.csv".into(),
            content_type: "text/csv".into(),
            storage_path: ".wisp/artifacts/sha256/aa/input.csv".into(),
            logical_key: Some(input_key.into()),
            size_bytes: Some(4),
            checksum: Some("a".repeat(64)),
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    store
        .save_run_input(&RunInput {
            id: "input".into(),
            run_id: "run".into(),
            artifact_version_id: Some(input_version.clone()),
            external_resource_id: None,
            source_ref: "data/input.csv".into(),
            role: "counts".into(),
            required: true,
            basis: LineageBasis::Declared,
            confidence: LineageConfidence::Exact,
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .save_external_resource(&ExternalResource {
            id: "restricted-cohort".into(),
            project_id: "p".into(),
            kind: "dataset".into(),
            uri: "s3://controlled/cohort-v3".into(),
            version: Some("v3".into()),
            checksum: Some("d".repeat(64)),
            size_bytes: Some(1024),
            license: Some("DUA-42".into()),
            visibility: "restricted".into(),
            access_instructions: Some("Request access from the data custodian".into()),
            accessed_at: Some(1),
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .save_run_input(&RunInput {
            id: "external-input".into(),
            run_id: "run".into(),
            artifact_version_id: None,
            external_resource_id: Some("restricted-cohort".into()),
            source_ref: "s3://controlled/cohort-v3".into(),
            role: "controlled_cohort".into(),
            required: true,
            basis: LineageBasis::Declared,
            confidence: LineageConfidence::Exact,
            created_at: 2,
        })
        .await
        .unwrap();

    let first_env = serde_json::json!({"context": {"id": "local", "kind": "local"}, "schema": 1});
    let reordered_env =
        serde_json::json!({"schema": 1, "context": {"kind": "local", "id": "local"}});
    assert_eq!(
        canonical_json_sha256(&first_env),
        canonical_json_sha256(&reordered_env)
    );
    let env_hash = store
        .record_run_environment_snapshot("run", Some("local"), &first_env)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_run_environment_snapshot("run")
            .await
            .unwrap()
            .unwrap()
            .hash,
        env_hash
    );
    store
        .save_run_code_snapshot(&RunCodeSnapshot {
            id: "code".into(),
            run_id: "run".into(),
            source_kind: "command".into(),
            source_path: None,
            source_text: "python analysis.py".into(),
            checksum: "b".repeat(64),
            storage_path: None,
            git_commit: Some("deadbeef".into()),
            dirty_patch: None,
            created_at: 1,
        })
        .await
        .unwrap();

    let output_key = "figure:t-cells";
    let output_artifact = logical_artifact_id("p", output_key);
    let output_version = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: output_artifact,
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "figure.png".into(),
            content_type: "image/png".into(),
            storage_path: ".wisp/artifacts/sha256/cc/figure.png".into(),
            logical_key: Some(output_key.into()),
            size_bytes: Some(8),
            checksum: Some("c".repeat(64)),
            producing_run_id: Some("run".into()),
            env_snapshot_hash: Some(env_hash),
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    store
        .save_run_output(&RunOutput {
            id: "output".into(),
            run_id: "run".into(),
            artifact_version_id: output_version.clone(),
            role: "figure".into(),
            logical_output_key: output_key.into(),
            source_path: "results/figure.png".into(),
            created_at: 2,
        })
        .await
        .unwrap();
    store
        .save_artifact_dependency(
            "dependency",
            &output_version,
            &input_version,
            Some("counts"),
            LineageBasis::Declared,
            LineageConfidence::Exact,
        )
        .await
        .unwrap();
    assert!(store
        .save_artifact_dependency(
            "cycle",
            &input_version,
            &output_version,
            None,
            LineageBasis::Inferred,
            LineageConfidence::Uncertain,
        )
        .await
        .is_err());

    assert_eq!(store.list_run_inputs("run").await.unwrap().len(), 2);
    assert_eq!(
        store
            .get_external_resource("restricted-cohort")
            .await
            .unwrap()
            .unwrap()
            .visibility,
        "restricted"
    );
    assert_eq!(store.list_run_outputs("run").await.unwrap().len(), 1);
    assert_eq!(
        store
            .get_run_output_version("run", output_key)
            .await
            .unwrap()
            .unwrap()
            .id,
        output_version
    );
    let dependencies = store
        .list_artifact_dependencies(&output_version)
        .await
        .unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].depends_on_version_id, input_version);
    assert_eq!(dependencies[0].basis, LineageBasis::Declared);
    assert_eq!(dependencies[0].confidence, LineageConfidence::Exact);
    assert_eq!(
        store.list_run_code_snapshots("run").await.unwrap()[0].source_text,
        "python analysis.py"
    );

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn artifact_versions_reject_cross_project_owners() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_artifact_owner_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    for (project, frame) in [("p1", "f1"), ("p2", "f2")] {
        store.create_project(project, project, "").await.unwrap();
        store
            .create_frame(frame, project, "OPERON", "m")
            .await
            .unwrap();
    }
    store
        .create_run(&RunRecord::new("run-p2", "p2", "local", "Other", "command"))
        .await
        .unwrap();
    let draft = ArtifactVersionDraft {
        version_id: None,
        artifact_id: "artifact".into(),
        project_id: "p1".into(),
        root_frame_id: "f2".into(),
        filename: "result.csv".into(),
        content_type: "text/csv".into(),
        storage_path: "result.csv".into(),
        logical_key: Some("path:result.csv".into()),
        size_bytes: Some(1),
        checksum: Some("a".repeat(64)),
        producing_run_id: None,
        env_snapshot_hash: None,
        materialization: ArtifactMaterialization::Snapshot,
        capture_timing: ArtifactCaptureTiming::AtCreation,
    };
    assert!(store.save_artifact_version(&draft).await.is_err());

    let mut draft = draft;
    draft.root_frame_id = "f1".into();
    draft.producing_run_id = Some("run-p2".into());
    assert!(store.save_artifact_version(&draft).await.is_err());
    assert!(store.get_artifact("artifact").await.unwrap().is_none());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn deleting_a_session_keeps_artifact_versions_owned_by_run_lineage() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_run_retention_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let mut run = RunRecord::new("run", "p", "local", "Analysis", "command");
    run.frame_id = Some("f".into());
    store.create_run(&run).await.unwrap();
    let version_id = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: "artifact".into(),
            project_id: "p".into(),
            root_frame_id: "f".into(),
            filename: "result.csv".into(),
            content_type: "text/csv".into(),
            storage_path: ".wisp/artifacts/sha256/aa/result.csv".into(),
            logical_key: Some("path:results/result.csv".into()),
            size_bytes: Some(4),
            checksum: Some("a".repeat(64)),
            producing_run_id: Some("run".into()),
            env_snapshot_hash: None,
            materialization: ArtifactMaterialization::Snapshot,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await
        .unwrap();
    store
        .save_run_output(&RunOutput {
            id: "output".into(),
            run_id: "run".into(),
            artifact_version_id: version_id.clone(),
            role: "table".into(),
            logical_output_key: "path:results/result.csv".into(),
            source_path: "results/result.csv".into(),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .save_run_artifact_link("compat", "run", "artifact", "table")
        .await
        .unwrap();

    assert_eq!(
        store.live_frame_project_id("f").await.unwrap().as_deref(),
        Some("p")
    );
    store.delete_session("f", "p").await.unwrap();

    assert_eq!(
        store.frame_project_id("f").await.unwrap().as_deref(),
        Some("p")
    );
    assert!(store.live_frame_project_id("f").await.unwrap().is_none());
    assert!(store.get_run("run").await.unwrap().is_some());
    assert!(store
        .get_artifact_version(&version_id)
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        store.list_run_outputs("run").await.unwrap()[0].artifact_version_id,
        version_id
    );
    assert!(store.list_sessions("p").await.unwrap().is_empty());

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn live_frame_lookup_excludes_deleted_frames_without_lineage() {
    let store = Store::open(std::path::Path::new(":memory:")).await.unwrap();
    store.create_project("p", "Project", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    assert_eq!(
        store.live_frame_project_id("f").await.unwrap().as_deref(),
        Some("p")
    );
    assert!(store
        .live_frame_project_id("missing")
        .await
        .unwrap()
        .is_none());
    store.delete_session("f", "p").await.unwrap();
    assert!(store.frame_project_id("f").await.unwrap().is_none());
    assert!(store.live_frame_project_id("f").await.unwrap().is_none());
}

#[tokio::test]
async fn provenance_roundtrip() {
    let tmp = std::env::temp_dir().join(format!("wisp_prov_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store.create_frame("f1", "p1", "OPERON", "m").await.unwrap();
    let snapshot = serde_json::json!({
        "language": "python",
        "version": "3.12.4",
        "packages": [{"name": "numpy", "version": "1.0"}],
    });
    let env_hash = store
        .record_env_snapshot(Some("Python 3.12.4"), &snapshot)
        .await
        .unwrap();
    let e = ExecLog {
        id: "e1".into(),
        frame_id: "f1".into(),
        cell_index: 0,
        tool: "python".into(),
        language: "python".into(),
        source: "savefig('out/fig.png')".into(),
        stdout: "done".into(),
        stderr: String::new(),
        exit_status: "ok".into(),
        wall_s: Some(1.5),
        files_written: vec!["out/fig.png".into()],
        files_read: vec!["data.csv".into()],
        env_hash: Some(env_hash.clone()),
    };
    store.insert_execution_log(&e).await.unwrap();
    let got = store
        .find_provenance_by_path("f1", "out/fig.png")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.source, "savefig('out/fig.png')");
    assert_eq!(got.files_read, vec!["data.csv".to_string()]);
    assert!(store
        .find_provenance_by_path("f1", "missing.png")
        .await
        .unwrap()
        .is_none());
    // LIKE-prefilter regressions: `_`/`%` must be escaped as literals, a
    // backslash path must match its JSON-encoded stored form, and a
    // suffix of a written path must not match (exact check, not substring).
    let e2 = ExecLog {
        id: "e2".into(),
        cell_index: 1,
        files_written: vec!["out/my_fig 100%.png".into(), r"C:\data\x.csv".into()],
        ..e.clone()
    };
    store.insert_execution_log(&e2).await.unwrap();
    for p in ["out/my_fig 100%.png", r"C:\data\x.csv"] {
        assert!(
            store
                .find_provenance_by_path("f1", p)
                .await
                .unwrap()
                .is_some(),
            "should find {p}"
        );
    }
    assert!(store
        .find_provenance_by_path("f1", "fig.png")
        .await
        .unwrap()
        .is_none());
    assert_eq!(got.env_hash.as_deref(), Some(env_hash.as_str()));
    assert!(got.environment_known());
    assert_eq!(
        store.get_env_snapshot(&env_hash).await.unwrap(),
        Some((
            Some("Python 3.12.4".into()),
            r#"[{"name":"numpy","version":"1.0"}]"#.into()
        ))
    );
    // What the interpreter said is read back whole, not only its packages.
    let kept = store
        .get_environment_snapshot(&env_hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.env_name.as_deref(), Some("Python 3.12.4"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&kept.snapshot_json).unwrap(),
        snapshot
    );
    assert!(store
        .get_environment_snapshot("nobody")
        .await
        .unwrap()
        .is_none());
    // The same environment is kept once, another one beside it.
    assert_eq!(
        store.record_env_snapshot(None, &snapshot).await.unwrap(),
        env_hash
    );
    let other = serde_json::json!({"language": "r", "version": "4.5.1", "packages": []});
    assert_ne!(
        store
            .record_env_snapshot(Some("R 4.5.1"), &other)
            .await
            .unwrap(),
        env_hash
    );
    assert!(store
        .frame_written_paths("f1")
        .await
        .unwrap()
        .contains("out/fig.png"));
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn an_environment_nobody_recorded_is_not_read_back_as_known() {
    let store = Store::open(std::path::Path::new(":memory:")).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    for (index, (language, env_hash, known)) in [
        ("r", None, false),
        ("r", Some("r-env"), true),
        ("python", None, false),
        // What the app guessed for commands before it stopped guessing.
        ("bash", Some("python-env"), false),
        ("bash", None, false),
        // A file tool ran no code.
        ("text", None, true),
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("out/{index}.csv");
        store
            .insert_execution_log(&ExecLog {
                id: format!("e{index}"),
                frame_id: "f".into(),
                cell_index: index as i64,
                tool: "tool".into(),
                language: language.into(),
                exit_status: "ok".into(),
                files_written: vec![path.clone()],
                env_hash: env_hash.map(str::to_owned),
                ..ExecLog::default()
            })
            .await
            .unwrap();
        let log = store
            .find_provenance_by_path("f", &path)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(log.env_hash.as_deref(), env_hash, "{language}");
        assert_eq!(log.environment_known(), known, "{language} {env_hash:?}");
    }
}

#[tokio::test]
async fn turn_undo_keeps_the_first_preimage_and_removes_owned_artifacts() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_turn_undo_store_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .create_frame("other", "p", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("other", 1, &Message::assistant("shared"))
        .await
        .unwrap();
    for (seq, message) in [
        Message::system("system"),
        Message::user("make a summary"),
        Message::assistant("[summary](summary.md)"),
        Message::assistant("[revised summary](summary.md)"),
    ]
    .iter()
    .enumerate()
    {
        store
            .append_message("f", seq as i64 + 1, message)
            .await
            .unwrap();
    }

    store
        .save_turn_file_undo(
            "f",
            2,
            "notes.md",
            true,
            Some(".wisp/undo/first"),
            Some("before"),
            Some("after-1"),
            true,
            None,
        )
        .await
        .unwrap();
    store
        .save_turn_file_undo(
            "f",
            2,
            "notes.md",
            true,
            Some(".wisp/undo/second"),
            Some("middle"),
            Some("after-2"),
            false,
            Some("the later destination was computed dynamically"),
        )
        .await
        .unwrap();
    let changes = store.list_turn_file_undo("f", 2).await.unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].before_snapshot_path.as_deref(),
        Some(".wisp/undo/first")
    );
    assert_eq!(changes[0].before_checksum.as_deref(), Some("before"));
    assert_eq!(changes[0].after_checksum.as_deref(), Some("after-2"));
    assert!(changes[0].reversible);
    assert!(changes[0].reason.is_none());

    let version_id = store
        .save_artifact(
            "artifact-1",
            "p",
            "f",
            "summary.md",
            "text/markdown",
            ".wisp/artifacts/summary.md",
        )
        .await
        .unwrap();
    let revised_version_id = store
        .save_artifact(
            "artifact-1",
            "p",
            "f",
            "summary.md",
            "text/markdown",
            ".wisp/artifacts/summary-v2.md",
        )
        .await
        .unwrap();
    let shared_version_id = store
        .save_artifact(
            "shared-artifact",
            "p",
            "f",
            "shared.md",
            "text/markdown",
            ".wisp/artifacts/shared.md",
        )
        .await
        .unwrap();
    store
        .replace_message_resource_links(
            "f",
            3,
            &[MessageResourceLink {
                id: "link-1".into(),
                frame_id: "f".into(),
                message_seq: 3,
                ordinal: 0,
                original_reference: "summary.md".into(),
                artifact_id: Some("artifact-1".into()),
                artifact_version_id: Some(version_id),
                display_name: "summary.md".into(),
                resource_kind: "markdown".into(),
                mime_type: "text/markdown".into(),
                status: "ready".into(),
                error: None,
                created_artifact: true,
                created_version: true,
                created_at: 1,
            }],
        )
        .await
        .unwrap();
    store
        .replace_message_resource_links(
            "f",
            4,
            &[
                MessageResourceLink {
                    id: "link-2".into(),
                    frame_id: "f".into(),
                    message_seq: 4,
                    ordinal: 0,
                    original_reference: "summary.md".into(),
                    artifact_id: Some("artifact-1".into()),
                    artifact_version_id: Some(revised_version_id),
                    display_name: "summary.md".into(),
                    resource_kind: "markdown".into(),
                    mime_type: "text/markdown".into(),
                    status: "ready".into(),
                    error: None,
                    created_artifact: false,
                    created_version: true,
                    created_at: 2,
                },
                MessageResourceLink {
                    id: "link-shared-owned".into(),
                    frame_id: "f".into(),
                    message_seq: 4,
                    ordinal: 1,
                    original_reference: "shared.md".into(),
                    artifact_id: Some("shared-artifact".into()),
                    artifact_version_id: Some(shared_version_id.clone()),
                    display_name: "shared.md".into(),
                    resource_kind: "markdown".into(),
                    mime_type: "text/markdown".into(),
                    status: "ready".into(),
                    error: None,
                    created_artifact: true,
                    created_version: true,
                    created_at: 2,
                },
            ],
        )
        .await
        .unwrap();
    store
        .replace_message_resource_links(
            "other",
            1,
            &[MessageResourceLink {
                id: "link-shared-external".into(),
                frame_id: "other".into(),
                message_seq: 1,
                ordinal: 0,
                original_reference: "shared.md".into(),
                artifact_id: Some("shared-artifact".into()),
                artifact_version_id: Some(shared_version_id),
                display_name: "shared.md".into(),
                resource_kind: "markdown".into(),
                mime_type: "text/markdown".into(),
                status: "ready".into(),
                error: None,
                created_artifact: false,
                created_version: false,
                created_at: 3,
            }],
        )
        .await
        .unwrap();

    assert_eq!(
        store.list_owned_message_artifacts("f", 1).await.unwrap(),
        vec![("summary.md".into(), "text/markdown".into())]
    );

    store.truncate_messages_for_undo("f", 1).await.unwrap();
    assert_eq!(store.load_messages("f").await.unwrap().len(), 1);
    assert!(store.list_turn_file_undo("f", 2).await.unwrap().is_empty());
    let remaining = store.list_artifacts("f").await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, "shared-artifact");
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn publication_evidence_retains_message_artifacts_during_undo_and_session_delete() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_publication_artifact_retention_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 1, &Message::user("prepare the figure"))
        .await
        .unwrap();
    store
        .append_message("f", 2, &Message::assistant("[figure](figure.png)"))
        .await
        .unwrap();
    let version_id = store
        .save_artifact(
            "figure-artifact",
            "p",
            "f",
            "figure.png",
            "image/png",
            ".wisp/artifacts/figure.png",
        )
        .await
        .unwrap();
    store
        .replace_message_resource_links(
            "f",
            2,
            &[MessageResourceLink {
                id: "figure-link".into(),
                frame_id: "f".into(),
                message_seq: 2,
                ordinal: 0,
                original_reference: "figure.png".into(),
                artifact_id: Some("figure-artifact".into()),
                artifact_version_id: Some(version_id.clone()),
                display_name: "figure.png".into(),
                resource_kind: "image".into(),
                mime_type: "image/png".into(),
                status: "ready".into(),
                error: None,
                created_artifact: true,
                created_version: true,
                created_at: 1,
            }],
        )
        .await
        .unwrap();
    store
        .create_publication("publication", "p", "Paper", "")
        .await
        .unwrap();
    store
        .create_publication_revision("revision", "publication", None, "Submission")
        .await
        .unwrap();
    store
        .save_publication_item(&PublicationItem {
            id: "figure".into(),
            revision_id: "revision".into(),
            parent_item_id: None,
            kind: PublicationItemKind::Figure,
            title: "Figure 1".into(),
            content: String::new(),
            ordinal: 0,
            metadata_json: "{}".into(),
            created_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();
    store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: "binding".into(),
            revision_id: "revision".into(),
            item_id: Some("figure".into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: version_id.clone(),
            purpose: "Figure 1".into(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Private,
        })
        .await
        .unwrap();

    assert!(store
        .list_owned_message_artifacts("f", 1)
        .await
        .unwrap()
        .is_empty());
    store.truncate_messages_for_undo("f", 1).await.unwrap();
    assert!(store
        .get_artifact_version(&version_id)
        .await
        .unwrap()
        .is_some());
    assert!(store
        .get_evidence_binding("binding")
        .await
        .unwrap()
        .is_some());

    store.delete_session("f", "p").await.unwrap();
    assert!(store
        .get_artifact_version(&version_id)
        .await
        .unwrap()
        .is_some());
    assert!(store.list_sessions("p").await.unwrap().is_empty());
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn assistant_project_hidden_from_user_lists() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_assistant_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("real", "Real", "/tmp/real")
        .await
        .unwrap();
    let assistant_id = crate::ASSISTANT_PROJECT_ID;
    store
        .create_project(assistant_id, "Assistant", "/tmp/assistant")
        .await
        .unwrap();

    store
        .create_frame("f-real", "real", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("f-real", 1, &Message::user("hello"))
        .await
        .unwrap();
    store
        .create_frame("f-assistant", assistant_id, "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("f-assistant", 1, &Message::user("assistant"))
        .await
        .unwrap();

    let projects = store.list_projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].0, "real");

    let recent = store.list_recent_sessions_detail(10).await.unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].project_id, "real");

    let hits = store
        .search_sessions(None, "hello", 10, None, None)
        .await
        .unwrap();
    assert!(hits.iter().all(|h| h.project_id == "real"));

    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn opening_the_application_store_deletes_leftover_scratch_projects() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("global.sqlite");
    let store = Store::open(&path).await.unwrap();
    store
        .create_project("real", "Real", "/tmp/real")
        .await
        .unwrap();
    // Scratch chat was removed; a crash could leave its hidden project behind.
    store
        .create_project("scratch:orphan", "Scratch", "/tmp/scratch")
        .await
        .unwrap();
    store
        .create_frame("f-scratch", "scratch:orphan", "OPERON", "m")
        .await
        .unwrap();
    store.pool.close().await;
    let store = Store::open_application(&path).await.unwrap();
    assert!(store.get_project("scratch:orphan").await.unwrap().is_none());
    assert!(store.get_project("real").await.unwrap().is_some());
    let projects = store.list_projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    store.pool.close().await;
}

fn exploration_test_artifact(
    artifact_id: &str,
    frame_id: &str,
    logical_key: &str,
    storage_path: &str,
) -> ArtifactVersionDraft {
    ArtifactVersionDraft {
        version_id: None,
        artifact_id: artifact_id.into(),
        project_id: "p".into(),
        root_frame_id: frame_id.into(),
        filename: storage_path.rsplit('/').next().unwrap().into(),
        content_type: "text/plain".into(),
        storage_path: storage_path.into(),
        logical_key: Some(logical_key.into()),
        size_bytes: Some(4),
        checksum: Some("f".repeat(64)),
        producing_run_id: None,
        env_snapshot_hash: None,
        materialization: ArtifactMaterialization::Snapshot,
        capture_timing: ArtifactCaptureTiming::AtCreation,
    }
}

async fn exploration_store_fixture(label: &str) -> (Store, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_exploration_{label}_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store
        .create_project("p", "Project", "/tmp/project")
        .await
        .unwrap();
    store
        .create_frame("main", "p", "OPERON", "model")
        .await
        .unwrap();
    store
        .append_message("main", 1, &Message::user("compare approaches"))
        .await
        .unwrap();
    store
        .append_message("main", 2, &Message::assistant("stable checkpoint"))
        .await
        .unwrap();
    store
        .create_frame("branch", "p", "OPERON", "model")
        .await
        .unwrap();
    (store, tmp)
}

async fn create_exploration_checkpoint_fixture(store: &Store) {
    store
        .create_workspace_snapshot(&WorkspaceSnapshotRecord {
            id: "snapshot".into(),
            project_id: "p".into(),
            manifest_json: r#"{"version":1,"files":[]}"#.into(),
            manifest_sha256: "a".repeat(64),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_context_archive(&ContextArchiveRecord {
            id: "archive".into(),
            project_id: "p".into(),
            frame_id: "main".into(),
            storage_path: ".wisp/history/archive.json".into(),
            checksum: "b".repeat(64),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_exploration_family(&ExplorationFamily {
            id: "family".into(),
            project_id: "p".into(),
            root_frame_id: "main".into(),
            mainline_frame_id: "main".into(),
            generation: 0,
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .create_exploration_checkpoint(&ExplorationCheckpoint {
            id: "checkpoint".into(),
            family_id: "family".into(),
            project_id: "p".into(),
            source_frame_id: "main".into(),
            source_message_seq: 2,
            source_frame_head_seq: 2,
            source_ui_event_seq: 0,
            source_ui_event_head_seq: 0,
            source_family_generation: 0,
            source_state_generation: store.project_state_generation("p").await.unwrap(),
            workspace_snapshot_id: "snapshot".into(),
            context_archive_id: "archive".into(),
            guard_hash: "c".repeat(64),
            entity_hash: "d".repeat(64),
            isolation_summary_json: r#"{"level":"full"}"#.into(),
            created_at: 1,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn exploration_history_migration_backfills_heads_and_is_idempotent() {
    let (store, tmp) = exploration_store_fixture("history-migration").await;
    create_exploration_checkpoint_fixture(&store).await;
    sqlx::query("UPDATE exploration_checkpoints SET source_ui_event_seq=7")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE exploration_checkpoints DROP COLUMN source_ui_event_head_seq")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(EXPLORATION_HISTORY_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;
    for _ in 0..2 {
        let reopened = Store::open(&tmp).await.unwrap();
        let checkpoint = reopened
            .get_exploration_checkpoint("checkpoint")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(checkpoint.source_ui_event_head_seq, 7);
        assert_eq!(checkpoint.source_ui_event_seq, 7);
        assert_eq!(checkpoint.source_message_seq, 2);
        reopened.pool.close().await;
    }
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn current_exploration_checkpoint_ignores_settled_rounds() {
    let (store, tmp) = exploration_store_fixture("settled-checkpoint").await;
    create_exploration_checkpoint_fixture(&store).await;

    // Older databases could retain a terminal exploration tombstone. It must not
    // make a later exploration round reuse that round's stale checkpoint.
    let mut connection = store.pool.acquire().await.unwrap();
    sqlx::query("PRAGMA ignore_check_constraints = ON")
        .execute(&mut *connection)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO explorations(\
           id,checkpoint_id,frame_id,name,status,workspace_dir,workspace_backend,\
           scope_generation,warnings_json,created_at,updated_at\
         ) VALUES('settled','checkpoint','branch','Settled','discarded','/tmp/settled',\
                  'copy',0,'[]',2,2)",
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    sqlx::query("PRAGMA ignore_check_constraints = OFF")
        .execute(&mut *connection)
        .await
        .unwrap();
    drop(connection);

    assert!(store
        .current_exploration_checkpoint_for_source("p", "main", "family", 0)
        .await
        .unwrap()
        .is_none());

    sqlx::query("DELETE FROM explorations WHERE id='settled'")
        .execute(&store.pool)
        .await
        .unwrap();
    store
        .create_exploration(&Exploration {
            id: "current".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Current round".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/current".into(),
            workspace_backend: "copy".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 3,
            updated_at: 3,
        })
        .await
        .unwrap();

    let current = store
        .current_exploration_checkpoint_for_source("p", "main", "family", 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.id, "checkpoint");

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_scope_state_machine_and_generations_are_isolated() {
    let (store, tmp) = exploration_store_fixture("scope").await;
    create_exploration_checkpoint_fixture(&store).await;
    store
        .create_exploration(&Exploration {
            id: "explore".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Alternative normalization".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/explorations/explore/workspace".into(),
            workspace_backend: "snapshot".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();

    assert_eq!(
        store
            .exploration_for_frame("branch")
            .await
            .unwrap()
            .unwrap()
            .id,
        "explore"
    );
    assert_eq!(store.list_explorations("main").await.unwrap().len(), 1);
    let summaries = store.list_project_explorations("p").await.unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].source_frame_id, "main");
    assert_eq!(summaries[0].checkpoint_user_index, 0);
    assert_eq!(summaries[0].isolation_summary_json, r#"{"level":"full"}"#);
    let frame_scope: Option<String> =
        sqlx::query_scalar("SELECT exploration_id FROM frames WHERE id='branch'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(frame_scope.as_deref(), Some("explore"));
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    assert!(store.mainline_frame_is_frozen("main").await.unwrap());
    assert!(!store.mainline_frame_is_frozen("branch").await.unwrap());
    assert!(!store
        .project_has_current_exploration_for_other_source("p", "main")
        .await
        .unwrap());
    assert!(store
        .project_has_current_exploration_for_other_source("p", "another-mainline")
        .await
        .unwrap());

    let branch_scope = StateScope::exploration("p", "explore");
    let main_scope = StateScope::mainline("p");
    assert_eq!(store.bump_state_generation(&branch_scope).await.unwrap(), 1);
    assert_eq!(store.state_generation(&branch_scope).await.unwrap(), 1);
    assert_eq!(store.project_state_generation("p").await.unwrap(), 0);
    assert_eq!(store.bump_state_generation(&main_scope).await.unwrap(), 1);
    assert_eq!(store.project_state_generation("p").await.unwrap(), 1);

    assert!(store
        .transition_exploration(
            "explore",
            ExplorationStatus::Creating,
            ExplorationStatus::Active,
        )
        .await
        .unwrap());
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    assert!(store.mainline_frame_is_frozen("main").await.unwrap());
    assert!(store
        .transition_exploration(
            "explore",
            ExplorationStatus::Active,
            ExplorationStatus::Promoting,
        )
        .await
        .unwrap());
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    assert!(store
        .transition_exploration(
            "explore",
            ExplorationStatus::Promoting,
            ExplorationStatus::Failed,
        )
        .await
        .unwrap());
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    assert!(store
        .transition_exploration(
            "explore",
            ExplorationStatus::Failed,
            ExplorationStatus::Active,
        )
        .await
        .is_err());
    assert!(store.bump_state_generation(&branch_scope).await.is_err());
    let family = store
        .get_exploration_family("family")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(family.mainline_frame_id, "main");
    assert_eq!(family.generation, 0);

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_promotion_merges_into_original_main_and_discards_candidate() {
    let (store, tmp) = exploration_store_fixture("promotion").await;
    create_exploration_checkpoint_fixture(&store).await;
    store
        .append_message("branch", 1, &Message::user("compare approaches"))
        .await
        .unwrap();
    store
        .append_message("branch", 2, &Message::assistant("stable checkpoint"))
        .await
        .unwrap();
    store
        .create_exploration(&Exploration {
            id: "explore".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Promote me".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/explorations/explore/workspace".into(),
            workspace_backend: "snapshot".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();
    store
        .transition_exploration(
            "explore",
            ExplorationStatus::Creating,
            ExplorationStatus::Active,
        )
        .await
        .unwrap();
    store
        .append_message("branch", 3, &Message::user("try selected approach"))
        .await
        .unwrap();
    store
        .append_message("branch", 4, &Message::assistant("selected result"))
        .await
        .unwrap();
    store
        .append_session_ui_event(
            "branch",
            1,
            r#"{"kind":"User","frame_id":"branch","text":"try selected approach"}"#,
        )
        .await
        .unwrap();
    store
        .create_frame("ordinary-branch", "p", "OPERON", "model")
        .await
        .unwrap();
    store
        .set_session_branch_point("ordinary-branch", "main", 0, "after_response")
        .await
        .unwrap();
    store
        .append_message("ordinary-branch", 1, &Message::user("ordinary branch"))
        .await
        .unwrap();
    let branch_version = store
        .save_artifact_version(&exploration_test_artifact(
            "artifact-branch",
            "branch",
            "path:result.txt",
            "result.txt",
        ))
        .await
        .unwrap();
    store
        .create_exploration_promotion(&ExplorationPromotion {
            id: "promotion".into(),
            exploration_id: "explore".into(),
            expected_guard_hash: "e".repeat(64),
            status: ExplorationPromotionStatus::Prepared,
            diff_json: r#"{"files":[]}"#.into(),
            journal_path: Some("exploration-promotions/promotion/journal.json".into()),
            error: None,
            started_at: 3,
            committed_at: None,
        })
        .await
        .unwrap();
    store
        .transition_exploration(
            "explore",
            ExplorationStatus::Active,
            ExplorationStatus::Promoting,
        )
        .await
        .unwrap();
    store
        .transition_exploration_promotion(
            "promotion",
            ExplorationPromotionStatus::Prepared,
            ExplorationPromotionStatus::FilesApplied,
            None,
        )
        .await
        .unwrap();
    store
        .commit_exploration_promotion_metadata("promotion")
        .await
        .unwrap();

    assert_eq!(
        store.frame_state_scope("main").await.unwrap(),
        Some(StateScope::mainline("p"))
    );
    assert!(store.frame_state_scope("branch").await.unwrap().is_none());
    assert!(store
        .get_exploration_family("family")
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .get_artifact_head("p", MAINLINE_SCOPE_KEY, "path:result.txt")
            .await
            .unwrap()
            .unwrap()
            .artifact_version_id,
        branch_version
    );
    assert_eq!(store.get_exploration("explore").await.unwrap(), None);
    assert_eq!(
        store
            .load_messages_with_seq("main")
            .await
            .unwrap()
            .into_iter()
            .map(|(seq, message)| (seq, message.content.as_text()))
            .collect::<Vec<_>>(),
        vec![
            (1, "compare approaches".into()),
            (2, "stable checkpoint".into()),
            (3, "try selected approach".into()),
            (4, "selected result".into()),
        ]
    );
    assert!(store.load_messages("branch").await.unwrap().is_empty());
    let mut sessions = store.list_sessions("p").await.unwrap();
    sessions.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].0, "main");
    assert_eq!(sessions[0].1, "compare approaches");
    assert_eq!(sessions[0].4, None);
    assert_eq!(sessions[1].0, "ordinary-branch");
    assert_eq!(sessions[1].1, "ordinary branch");
    assert_eq!(sessions[1].4.as_deref(), Some("main"));
    assert_eq!(
        store
            .list_session_branches("main", "p")
            .await
            .unwrap()
            .into_iter()
            .map(|branch| branch.id)
            .collect::<Vec<_>>(),
        vec!["ordinary-branch".to_string()]
    );
    assert_eq!(
        store
            .get_exploration_promotion("promotion")
            .await
            .unwrap()
            .unwrap()
            .status,
        ExplorationPromotionStatus::MetadataCommitted
    );
    assert_eq!(store.project_state_generation("p").await.unwrap(), 1);

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_promotion_recovery_migration_removes_legacy_cascade() {
    let (store, tmp) = exploration_store_fixture("promotion-recovery-migration").await;
    sqlx::query("DROP INDEX ix_exploration_promotions_exploration")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE exploration_promotions")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE exploration_promotions (\
           id TEXT PRIMARY KEY,\
           exploration_id TEXT NOT NULL REFERENCES explorations(id) ON DELETE CASCADE,\
           expected_guard_hash TEXT NOT NULL,status TEXT NOT NULL,diff_json TEXT NOT NULL,\
           journal_path TEXT,error TEXT,started_at INTEGER NOT NULL,committed_at INTEGER\
         )",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS ix_exploration_promotions_exploration \
         ON exploration_promotions(exploration_id,started_at DESC)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(EXPLORATION_PROMOTION_RECOVERY_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    let foreign_key_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_foreign_key_list('exploration_promotions')",
    )
    .fetch_one(&repaired.pool)
    .await
    .unwrap();
    assert_eq!(foreign_key_count, 0);

    create_exploration_checkpoint_fixture(&repaired).await;
    repaired
        .create_exploration(&Exploration {
            id: "explore".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Promote after migration".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/explorations/explore/workspace".into(),
            workspace_backend: "snapshot".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();
    repaired
        .transition_exploration(
            "explore",
            ExplorationStatus::Creating,
            ExplorationStatus::Active,
        )
        .await
        .unwrap();
    repaired
        .create_exploration_promotion(&ExplorationPromotion {
            id: "promotion".into(),
            exploration_id: "explore".into(),
            expected_guard_hash: "e".repeat(64),
            status: ExplorationPromotionStatus::Prepared,
            diff_json: r#"{"files":[]}"#.into(),
            journal_path: Some("exploration-promotions/promotion/journal.json".into()),
            error: None,
            started_at: 3,
            committed_at: None,
        })
        .await
        .unwrap();
    repaired
        .transition_exploration(
            "explore",
            ExplorationStatus::Active,
            ExplorationStatus::Promoting,
        )
        .await
        .unwrap();
    repaired
        .transition_exploration_promotion(
            "promotion",
            ExplorationPromotionStatus::Prepared,
            ExplorationPromotionStatus::FilesApplied,
            None,
        )
        .await
        .unwrap();
    repaired
        .commit_exploration_promotion_metadata("promotion")
        .await
        .unwrap();
    assert!(repaired.get_exploration("explore").await.unwrap().is_none());
    assert_eq!(
        repaired
            .get_exploration_promotion("promotion")
            .await
            .unwrap()
            .unwrap()
            .status,
        ExplorationPromotionStatus::MetadataCommitted
    );

    repaired.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn abandoning_exploration_round_discards_every_candidate_and_releases_mainline() {
    assert_exploration_round_can_be_resolved(false).await;
}

#[tokio::test]
async fn failed_exploration_round_can_discard_candidates_and_abandon_to_release_mainline() {
    assert_exploration_round_can_be_resolved(true).await;
}

async fn assert_exploration_round_can_be_resolved(failed: bool) {
    let (store, tmp) = exploration_store_fixture("abandon-round").await;
    store.create_project("target", "target", "").await.unwrap();
    create_exploration_checkpoint_fixture(&store).await;
    for (id, frame_id, created_at) in [("first", "branch", 2), ("second", "branch-two", 3)] {
        if frame_id != "branch" {
            store
                .create_frame(frame_id, "p", "OPERON", "model")
                .await
                .unwrap();
        }
        store
            .create_exploration(&Exploration {
                id: id.into(),
                checkpoint_id: "checkpoint".into(),
                frame_id: frame_id.into(),
                name: id.into(),
                status: ExplorationStatus::Creating,
                workspace_dir: format!("/tmp/explorations/{id}/workspace"),
                workspace_backend: "snapshot".into(),
                scope_generation: 0,
                warnings_json: "[]".into(),
                created_at,
                updated_at: created_at,
            })
            .await
            .unwrap();
        // A creation failure enters Failed directly; Active cannot transition
        // to Failed without first attempting promotion.
        let status = if failed {
            ExplorationStatus::Failed
        } else {
            ExplorationStatus::Active
        };
        store
            .transition_exploration(id, ExplorationStatus::Creating, status)
            .await
            .unwrap();
    }
    // Persisted rounds must remain recoverable after restarting the application.
    store.pool.close().await;
    let store = Store::open(&tmp).await.unwrap();
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    store.discard_exploration_scope("first").await.unwrap();
    assert!(store.get_exploration("first").await.unwrap().is_none());
    assert!(store.frame_project_id("branch").await.unwrap().is_none());
    assert!(store.project_mainline_is_frozen("p").await.unwrap());
    assert_eq!(store.list_project_explorations("p").await.unwrap().len(), 1);
    let delete_error = store.delete_session("main", "p").await.unwrap_err();
    assert!(delete_error
        .to_string()
        .contains("exploration_mainline_frozen"));
    let move_error = store
        .move_session_to_project("main", "p", "target", "moved-main")
        .await
        .unwrap_err();
    assert!(move_error
        .to_string()
        .contains("exploration_mainline_frozen"));

    let candidates = store.abandon_exploration_round("second").await.unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(!store.project_mainline_is_frozen("p").await.unwrap());
    assert!(store
        .list_project_explorations("p")
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .get_exploration_family("family")
        .await
        .unwrap()
        .is_none());
    assert_eq!(store.frame_message_head("main").await.unwrap(), 2);
    store.delete_session("main", "p").await.unwrap();
    assert!(store.frame_project_id("main").await.unwrap().is_none());

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn discarding_exploration_purges_all_private_records() {
    let (store, tmp) = exploration_store_fixture("discard-purge").await;
    create_exploration_checkpoint_fixture(&store).await;
    store
        .create_exploration(&Exploration {
            id: "explore".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Discard me".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/explorations/explore/workspace".into(),
            workspace_backend: "snapshot".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();
    store
        .transition_exploration(
            "explore",
            ExplorationStatus::Creating,
            ExplorationStatus::Active,
        )
        .await
        .unwrap();
    store
        .append_message("branch", 1, &Message::user("private analysis"))
        .await
        .unwrap();
    let version_id = store
        .save_artifact_version(&exploration_test_artifact(
            "artifact-private",
            "branch",
            "path:private.txt",
            "private.txt",
        ))
        .await
        .unwrap();
    let mut run = RunRecord::new("run-private", "p", "local", "Private run", "command");
    run.frame_id = Some("branch".into());
    run.status = RunStatus::Succeeded;
    store.create_run(&run).await.unwrap();
    let decision = ResearchNode::new(
        "decision-private",
        "p",
        ResearchNodeKind::Decision,
        "Private decision",
    )
    .unwrap();
    store
        .save_research_node_in_scope(&decision, &StateScope::exploration("p", "explore"))
        .await
        .unwrap();
    store
        .save_external_resource_in_scope(
            &ExternalResource {
                id: "resource-private".into(),
                project_id: "p".into(),
                kind: "dataset".into(),
                uri: "doi:10.0000/private".into(),
                version: Some("v1".into()),
                checksum: Some("e".repeat(64)),
                size_bytes: Some(4),
                license: None,
                visibility: "restricted".into(),
                access_instructions: None,
                accessed_at: Some(1),
                created_at: 1,
                updated_at: 1,
            },
            &StateScope::exploration("p", "explore"),
        )
        .await
        .unwrap();

    store.discard_exploration_scope("explore").await.unwrap();

    assert!(store.get_exploration("explore").await.unwrap().is_none());
    assert!(store.frame_project_id("branch").await.unwrap().is_none());
    assert!(store.load_messages("branch").await.unwrap().is_empty());
    assert!(store
        .get_artifact("artifact-private")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .get_artifact_version(&version_id)
        .await
        .unwrap()
        .is_none());
    assert!(store.get_run("run-private").await.unwrap().is_none());
    assert!(store
        .research_graph_owned_by_exploration("explore")
        .await
        .unwrap()
        .nodes
        .is_empty());
    assert!(store
        .list_external_resources_owned_by_exploration("explore")
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .list_exploration_effects("explore")
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .list_artifact_heads("p", "explore")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(store.frame_message_head("main").await.unwrap(), 2);

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn context_output_links_keep_the_checkpoint_reader_and_exclude_later_edges() {
    let (store, tmp) = exploration_store_fixture("context-output-links").await;
    store
        .upsert_execution_context(&ExecutionContext::new("local", "Local").unwrap())
        .await
        .unwrap();
    store
        .create_run(&RunRecord::new("r", "p", "local", "Analysis", "command"))
        .await
        .unwrap();
    let version = store
        .save_artifact_version(&exploration_test_artifact(
            "a",
            "main",
            "path:report.tsv",
            "before.tsv",
        ))
        .await
        .unwrap();
    store
        .save_run_artifact_link("output", "r", "a", "table")
        .await
        .unwrap();
    create_exploration_checkpoint_fixture(&store).await;
    store
        .capture_exploration_baseline_entities("checkpoint")
        .await
        .unwrap();
    store
        .record_exploration_baseline_artifact_head(&ExplorationBaselineArtifactHead {
            checkpoint_id: "checkpoint".into(),
            logical_key: "path:report.tsv".into(),
            artifact_id: "a".into(),
            artifact_version_id: version,
            fingerprint: "e".repeat(64),
        })
        .await
        .unwrap();
    store
        .create_exploration(&Exploration {
            id: "e".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Branch".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/explore".into(),
            workspace_backend: "snapshot".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();
    store
        .save_artifact("later", "p", "main", "later.txt", "text/plain", "later.txt")
        .await
        .unwrap();
    store
        .save_run_artifact_link("late-output", "r", "later", "text")
        .await
        .unwrap();
    let branch = StateScope::exploration("p", "e");
    let links = store
        .context_run_artifacts(&branch, "local", Some("branch"))
        .await
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(
        (
            links[0].artifact_id.as_str(),
            links[0].reader_session.as_str()
        ),
        ("a", "branch")
    );
    assert!(store
        .context_run_artifacts(&branch, "local", Some("main"))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .context_run_artifacts(&StateScope::mainline("p"), "local", None)
            .await
            .unwrap()
            .len(),
        2
    );
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_artifact_heads_keep_same_logical_key_private() {
    let (store, tmp) = exploration_store_fixture("artifact-head").await;
    create_exploration_checkpoint_fixture(&store).await;
    store
        .create_exploration(&Exploration {
            id: "explore".into(),
            checkpoint_id: "checkpoint".into(),
            frame_id: "branch".into(),
            name: "Alternative".into(),
            status: ExplorationStatus::Creating,
            workspace_dir: "/tmp/explore".into(),
            workspace_backend: "snapshot".into(),
            scope_generation: 0,
            warnings_json: "[]".into(),
            created_at: 2,
            updated_at: 2,
        })
        .await
        .unwrap();

    let main_version = store
        .save_artifact_version(&exploration_test_artifact(
            "artifact-main",
            "main",
            "path:results/table.tsv",
            "results/table.tsv",
        ))
        .await
        .unwrap();
    let branch_version = store
        .save_artifact_version(&exploration_test_artifact(
            "artifact-branch",
            "branch",
            "path:results/table.tsv",
            "/tmp/explore/results/table.tsv",
        ))
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    store
        .upsert_artifact_head(&ArtifactHead {
            project_id: "p".into(),
            scope_key: MAINLINE_SCOPE_KEY.into(),
            logical_key: "path:results/table.tsv".into(),
            artifact_id: "artifact-main".into(),
            artifact_version_id: main_version.clone(),
            updated_at: now,
        })
        .await
        .unwrap();
    store
        .upsert_artifact_head(&ArtifactHead {
            project_id: "p".into(),
            scope_key: "explore".into(),
            logical_key: "path:results/table.tsv".into(),
            artifact_id: "artifact-branch".into(),
            artifact_version_id: branch_version.clone(),
            updated_at: now,
        })
        .await
        .unwrap();
    store
        .record_exploration_baseline_artifact_head(&ExplorationBaselineArtifactHead {
            checkpoint_id: "checkpoint".into(),
            logical_key: "path:results/table.tsv".into(),
            artifact_id: "artifact-main".into(),
            artifact_version_id: main_version.clone(),
            fingerprint: "e".repeat(64),
        })
        .await
        .unwrap();
    store
        .record_exploration_baseline_entity(&ExplorationBaselineEntity {
            checkpoint_id: "checkpoint".into(),
            entity_kind: "run".into(),
            entity_id: "run-baseline".into(),
            version_id: None,
            fingerprint: "a".repeat(64),
        })
        .await
        .unwrap();

    let main = store
        .get_artifact_head("p", MAINLINE_SCOPE_KEY, "path:results/table.tsv")
        .await
        .unwrap()
        .unwrap();
    let branch = store
        .get_artifact_head("p", "explore", "path:results/table.tsv")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(main.artifact_version_id, main_version);
    assert_eq!(branch.artifact_version_id, branch_version);
    assert_eq!(
        store
            .list_artifact_heads("p", MAINLINE_SCOPE_KEY)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_artifact_heads("p", "explore")
            .await
            .unwrap()
            .len(),
        1
    );

    let raw_same_key: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM artifacts WHERE project_id='p' AND logical_key='path:results/table.tsv'",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(raw_same_key, 2);

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_checkpoint_rejects_stale_mainline_state() {
    let (store, tmp) = exploration_store_fixture("stale-checkpoint").await;
    store
        .create_workspace_snapshot(&WorkspaceSnapshotRecord {
            id: "snapshot".into(),
            project_id: "p".into(),
            manifest_json: "{}".into(),
            manifest_sha256: "a".repeat(64),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_context_archive(&ContextArchiveRecord {
            id: "archive".into(),
            project_id: "p".into(),
            frame_id: "main".into(),
            storage_path: ".wisp/history/archive.json".into(),
            checksum: "b".repeat(64),
            created_at: 1,
        })
        .await
        .unwrap();
    store
        .create_exploration_family(&ExplorationFamily {
            id: "family".into(),
            project_id: "p".into(),
            root_frame_id: "main".into(),
            mainline_frame_id: "main".into(),
            generation: 0,
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();
    store
        .bump_state_generation(&StateScope::mainline("p"))
        .await
        .unwrap();
    let stale = ExplorationCheckpoint {
        id: "checkpoint".into(),
        family_id: "family".into(),
        project_id: "p".into(),
        source_frame_id: "main".into(),
        source_message_seq: 2,
        source_frame_head_seq: 2,
        source_ui_event_seq: 0,
        source_ui_event_head_seq: 0,
        source_family_generation: 0,
        source_state_generation: 0,
        workspace_snapshot_id: "snapshot".into(),
        context_archive_id: "archive".into(),
        guard_hash: "c".repeat(64),
        entity_hash: "d".repeat(64),
        isolation_summary_json: "{}".into(),
        created_at: 1,
    };
    assert!(store.create_exploration_checkpoint(&stale).await.is_err());

    store
        .append_message("main", 3, &Message::user("mainline moved"))
        .await
        .unwrap();
    let mut wrong_head = stale;
    wrong_head.id = "checkpoint-2".into();
    wrong_head.source_state_generation = 1;
    assert!(store
        .create_exploration_checkpoint(&wrong_head)
        .await
        .is_err());

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn project_state_revisions_are_immutable_and_compaction_safe() {
    let (store, tmp) = exploration_store_fixture("state-revisions").await;
    for (snapshot_id, archive_id, checksum) in [
        ("revision-snapshot-1", "revision-archive-1", "a"),
        ("revision-snapshot-2", "revision-archive-2", "b"),
    ] {
        store
            .create_workspace_snapshot(&WorkspaceSnapshotRecord {
                id: snapshot_id.into(),
                project_id: "p".into(),
                manifest_json: "{}".into(),
                manifest_sha256: checksum.repeat(64),
                created_at: 1,
            })
            .await
            .unwrap();
        store
            .create_context_archive(&ContextArchiveRecord {
                id: archive_id.into(),
                project_id: "p".into(),
                frame_id: "main".into(),
                storage_path: format!("exploration-contexts/{archive_id}.json"),
                checksum: checksum.repeat(64),
                created_at: 1,
            })
            .await
            .unwrap();
    }
    let first = ProjectStateRevision {
        id: "revision-1".into(),
        project_id: "p".into(),
        frame_id: "main".into(),
        // The first revision after an upgrade may start after legacy turns.
        turn_index: 5,
        message_seq: 2,
        ui_event_seq: 10,
        parent_revision_id: None,
        workspace_snapshot_id: "revision-snapshot-1".into(),
        workspace_manifest_sha256: "a".repeat(64),
        workspace_delta_json: r#"{"kind":"full","entries":[]}"#.into(),
        artifact_heads_json: "[]".into(),
        entities_json: "[]".into(),
        run_ids_json: "[]".into(),
        decision_ids_json: "[]".into(),
        external_effects_json: "[]".into(),
        context_archive_id: "revision-archive-1".into(),
        state_generation: 0,
        is_full: true,
        created_at: 1,
    };
    assert!(store.create_project_state_revision(&first).await.unwrap());
    assert!(!store.create_project_state_revision(&first).await.unwrap());

    let mut second = first.clone();
    second.id = "revision-2".into();
    second.turn_index = 6;
    // Compaction can reuse a low model message sequence; turn_index remains
    // the unique stable boundary.
    second.message_seq = 2;
    second.ui_event_seq = 12;
    second.parent_revision_id = Some(first.id.clone());
    second.workspace_snapshot_id = "revision-snapshot-2".into();
    second.workspace_manifest_sha256 = "b".repeat(64);
    second.context_archive_id = "revision-archive-2".into();
    second.is_full = false;
    second.created_at = 2;
    assert!(store.create_project_state_revision(&second).await.unwrap());
    assert_eq!(
        store
            .project_state_revision_for_boundary("main", 2, "revision-snapshot-2")
            .await
            .unwrap()
            .unwrap()
            .turn_index,
        6
    );
    assert_eq!(
        store.list_project_state_revisions("main").await.unwrap(),
        vec![first, second]
    );
    assert_eq!(
        store
            .list_project_state_revision_summaries("main", 6, 6)
            .await
            .unwrap(),
        vec![ProjectStateRevisionSummary {
            frame_id: "main".into(),
            turn_index: 6,
        }]
    );
    assert!(store
        .list_project_state_revision_summaries("main", 0, 201)
        .await
        .is_err());

    store.pool.close().await;
    let reopened = Store::open(&tmp).await.unwrap();
    assert_eq!(
        reopened
            .list_project_state_revisions("main")
            .await
            .unwrap()
            .len(),
        2
    );
    reopened.truncate_messages("main", 0).await.unwrap();
    assert!(reopened
        .list_project_state_revisions("main")
        .await
        .unwrap()
        .is_empty());
    reopened.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_migration_repairs_partial_legacy_state() {
    let (store, tmp) = exploration_store_fixture("migration").await;
    let version = store
        .save_artifact_version(&exploration_test_artifact(
            "artifact-main",
            "main",
            "path:result.txt",
            "result.txt",
        ))
        .await
        .unwrap();
    for table in [
        "project_state_revisions",
        "exploration_promotions",
        "exploration_effects",
        "exploration_baseline_artifact_heads",
        "exploration_baseline_entities",
        "explorations",
        "exploration_checkpoints",
        "exploration_families",
        "context_archives",
        "workspace_snapshots",
        "artifact_heads",
        "project_state_counters",
    ] {
        sqlx::query(&format!("DROP TABLE {table}"))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    for table in [
        "frames",
        "artifacts",
        "runs",
        "research_nodes",
        "research_edges",
        "external_resources",
    ] {
        sqlx::query(&format!("ALTER TABLE {table} DROP COLUMN exploration_id"))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    sqlx::query("DROP INDEX IF EXISTS ix_artifacts_project_logical_key")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE UNIQUE INDEX ux_artifacts_project_logical_key \
         ON artifacts(project_id,logical_key) WHERE logical_key IS NOT NULL",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(EXPLORATION_BRANCHES_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(PROJECT_STATE_REVISIONS_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;

    let repaired = Store::open(&tmp).await.unwrap();
    for table in [
        "project_state_revisions",
        "exploration_families",
        "exploration_checkpoints",
        "explorations",
        "artifact_heads",
        "exploration_promotions",
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        )
        .bind(table)
        .fetch_one(&repaired.pool)
        .await
        .unwrap();
        assert!(exists, "missing repaired table {table}");
    }
    for table in [
        "frames",
        "artifacts",
        "runs",
        "research_nodes",
        "research_edges",
        "external_resources",
    ] {
        assert!(Store::has_column(&repaired.pool, table, "exploration_id")
            .await
            .unwrap());
    }
    let old_unique: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' \
         AND name='ux_artifacts_project_logical_key')",
    )
    .fetch_one(&repaired.pool)
    .await
    .unwrap();
    assert!(!old_unique);
    let head = repaired
        .get_artifact_head("p", MAINLINE_SCOPE_KEY, "path:result.txt")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head.artifact_version_id, version);
    repaired
        .save_artifact_version(&exploration_test_artifact(
            "artifact-second",
            "branch",
            "path:result.txt",
            "/tmp/explore/result.txt",
        ))
        .await
        .unwrap();

    repaired.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn exploration_schema_has_no_retained_discard_state() {
    let (store, tmp) = exploration_store_fixture("no-archive").await;
    let columns = sqlx::query("PRAGMA table_info(explorations)")
        .fetch_all(&store.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String, _>("name").unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert!(!columns.contains("archived_at"));
    assert!(!columns.contains("promoted_at"));
    assert!(!columns.contains("discarded_at"));

    create_exploration_checkpoint_fixture(&store).await;
    for status in ["archived", "promoted", "discarded"] {
        let error = sqlx::query(
            "INSERT INTO explorations(\
               id,checkpoint_id,frame_id,name,status,workspace_dir,workspace_backend,\
               scope_generation,warnings_json,created_at,updated_at\
             ) VALUES(?, 'checkpoint','branch','Retired state',?,'/tmp/retired',\
                      'copy',0,'[]',1,1)",
        )
        .bind(status)
        .bind(status)
        .execute(&store.pool)
        .await
        .unwrap_err();
        assert!(error.to_string().contains("CHECK constraint failed"));
    }

    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn research_journey_notes_follow_exploration_baseline_and_export() {
    let (store, path) = exploration_store_fixture("journal").await;
    create_exploration_checkpoint_fixture(&store).await;
    let main = StateScope::mainline("p");
    let input = wisp_dto::ResearchJournalInput {
        title: "Baseline note".into(),
        body: "Known before branching".into(),
        category: "progress".into(),
        occurred_at: 100,
    };
    let baseline = store
        .add_research_journal_entry(&main, &input)
        .await
        .unwrap();
    store
        .capture_exploration_baseline_entities("checkpoint")
        .await
        .unwrap();
    for (id, frame) in [("explore", "branch"), ("sibling", "sibling-frame")] {
        if frame != "branch" {
            store
                .create_frame(frame, "p", "OPERON", "model")
                .await
                .unwrap();
        }
        store
            .create_exploration(&Exploration {
                id: id.into(),
                checkpoint_id: "checkpoint".into(),
                frame_id: frame.into(),
                name: id.into(),
                status: ExplorationStatus::Creating,
                workspace_dir: format!("/tmp/{id}"),
                workspace_backend: "snapshot".into(),
                scope_generation: 0,
                warnings_json: "[]".into(),
                created_at: 2,
                updated_at: 2,
            })
            .await
            .unwrap();
    }
    let branch = StateScope::exploration("p", "explore");
    let sibling = StateScope::exploration("p", "sibling");
    let private = store
        .add_research_journal_entry(
            &branch,
            &wisp_dto::ResearchJournalInput {
                title: "Private note".into(),
                ..input.clone()
            },
        )
        .await
        .unwrap();
    let later = store
        .add_research_journal_entry(
            &main,
            &wisp_dto::ResearchJournalInput {
                title: "Later mainline note".into(),
                ..input.clone()
            },
        )
        .await
        .unwrap();
    let entries = store
        .research_journey(&branch, 0, 86400)
        .await
        .unwrap()
        .entries;
    assert!(entries.iter().any(|e| e.source_id == baseline));
    assert!(entries.iter().any(|e| e.source_id == private));
    assert!(!entries.iter().any(|e| e.source_id == later));
    assert!(!store
        .research_journey(&sibling, 0, 86400)
        .await
        .unwrap()
        .entries
        .iter()
        .any(|e| e.source_id == private));
    assert!(!store
        .research_journey(&main, 0, 86400)
        .await
        .unwrap()
        .entries
        .iter()
        .any(|e| e.source_id == private));
    let calendar = store
        .research_calendar(&["p".into()], 0, 86400)
        .await
        .unwrap();
    assert_eq!(
        calendar[0].history,
        store.research_journey(&main, 0, 86400).await.unwrap()
    );
    assert!(!calendar[0]
        .history
        .entries
        .iter()
        .any(|e| e.source_id == private));
    assert!(calendar[0]
        .history
        .entries
        .iter()
        .any(|e| e.source_id == later));
    let archive = path.with_extension("export.db");
    let target_path = path.with_extension("target.db");
    store.export_project_database("p", &archive).await.unwrap();
    let target = Store::open(&target_path).await.unwrap();
    target
        .import_project_database(&archive, "p", std::path::Path::new("/tmp/imported-journal"))
        .await
        .unwrap();
    assert_eq!(
        target.research_journey(&main, 0, 86400).await.unwrap(),
        store.research_journey(&main, 0, 86400).await.unwrap()
    );
    drop(target);
    drop(store);
    for file in [path, archive, target_path] {
        let _ = std::fs::remove_file(file);
    }
}

#[tokio::test]
async fn project_star_persists_and_preserves_recency() {
    let tmp = std::env::temp_dir().join(format!("wisp_star_{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("old", "Old", "").await.unwrap();
    store.create_project("new", "New", "").await.unwrap();
    sqlx::query("UPDATE projects SET updated_at=CASE id WHEN 'old' THEN 10 ELSE 20 END")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store.starred_project_ids().await.unwrap().is_empty());
    store.set_project_starred("old", true).await.unwrap();
    store.set_project_starred("old", true).await.unwrap();
    let rows = store.list_projects().await.unwrap();
    assert_eq!(rows[0].0, "old");
    assert_eq!(rows[0].4, 10);
    store.set_project_starred("new", true).await.unwrap();
    assert_eq!(store.list_projects().await.unwrap()[0].0, "new");
    store.set_project_starred("new", false).await.unwrap();
    store.pool.close().await;
    let store = Store::open(&tmp).await.unwrap();
    assert!(store.starred_project_ids().await.unwrap().contains("old"));
    assert_eq!(store.list_projects().await.unwrap()[0].0, "old");
    store.set_project_starred("old", false).await.unwrap();
    assert_eq!(store.list_projects().await.unwrap()[0].0, "new");
    assert!(store.set_project_starred("missing", true).await.is_err());
    store
        .create_project(crate::ASSISTANT_PROJECT_ID, "Assistant", "")
        .await
        .unwrap();
    assert!(store
        .set_project_starred(crate::ASSISTANT_PROJECT_ID, true)
        .await
        .is_err());
    // Simulate an older database and rerun the idempotent migration.
    sqlx::query("ALTER TABLE projects DROP COLUMN starred")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(PROJECT_STARS_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    store.pool.close().await;
    let store = Store::open(&tmp).await.unwrap();
    Store::migrate(&store.pool).await.unwrap();
    assert!(store.starred_project_ids().await.unwrap().is_empty());
    store.set_project_starred("old", true).await.unwrap();
    store.delete_project("old").await.unwrap();
    assert!(store.starred_project_ids().await.unwrap().is_empty());
    store.pool.close().await;
    let _ = std::fs::remove_file(tmp);
}

#[tokio::test]
async fn message_activity_index_is_repaired_idempotently_and_covers_max_timestamp() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(&root.path().join("index.sqlite"))
        .await
        .unwrap();
    store.create_project("p", "Project", "").await.unwrap();
    store
        .create_frame("f", "p", "agent", "model")
        .await
        .unwrap();
    store
        .append_message("f", 1, &Message::user("question"))
        .await
        .unwrap();
    store
        .append_message("f", 2, &Message::assistant("answer"))
        .await
        .unwrap();
    let expected = store.list_session_last_roles("p").await.unwrap();
    sqlx::query("DROP INDEX ix_messages_frame_ts")
        .execute(&store.pool)
        .await
        .unwrap();
    Store::migrate(&store.pool).await.unwrap();
    Store::migrate(&store.pool).await.unwrap();
    let plan = sqlx::query("EXPLAIN QUERY PLAN SELECT f.id, (SELECT COALESCE(MAX(ts), f.updated_at) FROM messages m WHERE m.frame_id=f.id) > f.seen_at FROM frames f WHERE f.project_id=?")
        .bind("p").fetch_all(&store.pool).await.unwrap();
    assert!(plan.iter().any(|row| row
        .get::<String, _>("detail")
        .contains("COVERING INDEX ix_messages_frame_ts")));
    assert_eq!(store.list_session_last_roles("p").await.unwrap(), expected);
    store.mark_frame_seen("f").await.unwrap();
    assert!(!store.list_session_last_roles("p").await.unwrap()[0].2);
}

#[tokio::test]
async fn load_messages_since_appends_and_resets_when_history_is_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("since.sqlite")).await.unwrap();
    store.create_project("p1", "proj", "").await.unwrap();
    store
        .create_frame("f1", "p1", "OPERON", "m3")
        .await
        .unwrap();
    let texts = |delta: &MessageLogDelta| {
        delta
            .messages
            .iter()
            .map(|message| message.content.as_text())
            .collect::<Vec<_>>()
    };

    let empty = store.load_messages_since("f1", None).await.unwrap();
    assert!(empty.reset && empty.messages.is_empty() && empty.cursor.is_none());

    store
        .append_message("f1", 0, &Message::user("one"))
        .await
        .unwrap();
    store
        .append_message("f1", 1, &Message::assistant("two"))
        .await
        .unwrap();
    let first = store.load_messages_since("f1", None).await.unwrap();
    assert!(first.reset);
    assert_eq!(texts(&first), ["one", "two"]);
    let cursor = first.cursor.clone().unwrap();
    assert_eq!((cursor.epoch, cursor.seq, cursor.rows), (0, 1, 2));

    let idle = store
        .load_messages_since("f1", Some(&cursor))
        .await
        .unwrap();
    assert!(!idle.reset && idle.messages.is_empty());
    assert_eq!(idle.cursor.as_ref(), Some(&cursor));

    store
        .append_message("f1", 2, &Message::assistant("three"))
        .await
        .unwrap();
    let appended = store
        .load_messages_since("f1", Some(&cursor))
        .await
        .unwrap();
    assert!(!appended.reset);
    assert_eq!(texts(&appended), ["three"]);
    let cursor = appended.cursor.unwrap();
    assert_eq!((cursor.seq, cursor.rows), (2, 3));

    // Undo and a new reply at the same seq: the row at the cursor is new.
    store.truncate_model_context("f1", 1).await.unwrap();
    store
        .append_message("f1", 2, &Message::assistant("again"))
        .await
        .unwrap();
    let rewritten = store
        .load_messages_since("f1", Some(&cursor))
        .await
        .unwrap();
    assert!(rewritten.reset);
    assert_eq!(texts(&rewritten), ["one", "two", "again"]);
    let cursor = rewritten.cursor.unwrap();

    // A row removed below the cursor (timer turn replacement) changes the count.
    sqlx::query("DELETE FROM messages WHERE frame_id='f1' AND seq=0")
        .execute(&store.pool)
        .await
        .unwrap();
    let shrunk = store
        .load_messages_since("f1", Some(&cursor))
        .await
        .unwrap();
    assert!(shrunk.reset);
    assert_eq!(texts(&shrunk), ["two", "again"]);
    let cursor = shrunk.cursor.unwrap();

    // Compaction moves the head to a new epoch.
    sqlx::query("UPDATE frames SET head_epoch=1 WHERE id='f1'")
        .execute(&store.pool)
        .await
        .unwrap();
    let compacted = store
        .load_messages_since("f1", Some(&cursor))
        .await
        .unwrap();
    assert!(compacted.reset && compacted.messages.is_empty() && compacted.cursor.is_none());
}

#[tokio::test]
async fn active_run_summaries_skip_finished_runs_in_scope() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("runs.sqlite")).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    for (id, status) in [
        ("queued", RunStatus::Submitted),
        ("live", RunStatus::Running),
        ("stopping", RunStatus::Cancelling),
        ("paused", RunStatus::Paused),
        ("done", RunStatus::Succeeded),
        ("broken", RunStatus::Failed),
    ] {
        let mut run = RunRecord::new(id, "p", "local", id, "command");
        run.status = status;
        run.stdout_tail = Some("x".repeat(64 * 1024));
        store.create_run(&run).await.unwrap();
    }
    let mut ids = store
        .list_active_run_summaries_in_scope(&StateScope::mainline("p"))
        .await
        .unwrap()
        .into_iter()
        .map(|run| run.id)
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, ["live", "queued", "stopping"]);
    assert_eq!(
        store
            .list_run_summaries_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap()
            .len(),
        6
    );
}

#[tokio::test]
async fn schedule_host_migration_runs_twice_and_leaves_older_rows_unowned() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("old.sqlite")).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    // A database from before the column: neither it nor its record is
    // there, and a WebView timer was saved then.
    sqlx::query("ALTER TABLE schedules DROP COLUMN host")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(SCHEDULE_HOST_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO schedules(id,project_id,frame_id,replace_previous_turn,name,prompt,\
         interval_secs,enabled,next_run_at,created_at,updated_at) \
         VALUES('old','p','f',1,'check','check',3600,1,100,1,1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    Store::migrate(&store.pool).await.unwrap();
    // Again, recorded or not, it changes nothing and fails nothing.
    Store::migrate(&store.pool).await.unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(SCHEDULE_HOST_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    Store::migrate(&store.pool).await.unwrap();
    assert!(store
        .schema_migrations()
        .await
        .unwrap()
        .contains(&SCHEDULE_HOST_MIGRATION.to_string()));
    let old = store.get_schedule("old").await.unwrap().unwrap();
    assert_eq!(old.host, None);
    assert!(old.replace_previous_turn);
    // Still the WebView's alone.
    assert_eq!(
        store
            .due_schedules_for_host(1_000, None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(store
        .due_schedules_for_host(1_000, Some(EMBEDDED_SCHEDULE_HOST))
        .await
        .unwrap()
        .is_empty());
    store.pool.close().await;
}

/// Four two-message turns after a system row. Every message is followed by
/// one visual event and its `MessageBoundary`, so a turn spans four events.
async fn budgeted_transcript_fixture() -> (std::path::PathBuf, Store) {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_transcript_budget_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .append_message("f", 0, &Message::system("sys"))
        .await
        .unwrap();
    for turn in 0..4_i64 {
        for (seq, message) in [
            (turn * 2 + 1, Message::user(format!("question {turn}"))),
            (turn * 2 + 2, Message::assistant(format!("answer {turn}"))),
        ] {
            store.append_message("f", seq, &message).await.unwrap();
            let event = if seq % 2 == 1 {
                serde_json::json!({"kind":"User","frame_id":"f","text":format!("question {turn}")})
            } else {
                serde_json::json!({"kind":"Text","frame_id":"f","delta":format!("answer {turn}")})
            };
            store
                .append_session_ui_event("f", seq * 2 - 1, &event.to_string())
                .await
                .unwrap();
            store
                .append_session_ui_event(
                    "f",
                    seq * 2,
                    &serde_json::json!({"kind":"MessageBoundary","frame_id":"f","seq":seq})
                        .to_string(),
                )
                .await
                .unwrap();
        }
    }
    (tmp, store)
}

#[tokio::test]
async fn a_transcript_page_stops_at_its_event_budget_and_continues_from_the_cut() {
    let (tmp, store) = budgeted_transcript_fixture().await;
    let budget = TranscriptPageBudget {
        max_events: 8,
        max_messages: usize::MAX,
    };
    // Twenty turns are allowed, but only the two newest fit in eight events.
    let (latest, outline) = store
        .load_session_transcript_page_with_outline("f", None, 20, budget)
        .await
        .unwrap();
    assert_eq!(latest.messages.first().unwrap().0, 5);
    assert_eq!(latest.messages.last().unwrap().0, 8);
    assert_eq!(latest.next_before_seq, Some(5));
    assert_eq!(latest.user_offset, 2);
    assert_eq!(latest.ui_events.len(), 8);
    assert!(latest.ui_events[0].contains("question 2"));
    // The outline still lists every turn, including the ones not loaded.
    assert_eq!(outline, store.load_session_outline("f").await.unwrap());
    assert_eq!(
        outline
            .iter()
            .map(|entry| (entry.user_index, entry.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (0, "question 0"),
            (1, "question 1"),
            (2, "question 2"),
            (3, "question 3"),
        ]
    );

    // The older page uses the same budget and reaches the start of history.
    let (earlier, _) = store
        .load_session_transcript_page_with_outline("f", latest.next_before_seq, 20, budget)
        .await
        .unwrap();
    assert_eq!(earlier.messages.first().unwrap().0, 0);
    assert_eq!(earlier.messages.last().unwrap().0, 4);
    assert_eq!(earlier.next_before_seq, None);
    assert_eq!(earlier.user_offset, 0);
    assert_eq!(earlier.ui_events.len(), 8);
    assert!(earlier.ui_events[0].contains("question 0"));
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn a_transcript_page_budget_never_drops_the_newest_turn_or_changes_unbounded_reads() {
    let (tmp, store) = budgeted_transcript_fixture().await;
    // A budget smaller than one turn still returns that turn whole.
    for budget in [
        TranscriptPageBudget {
            max_events: 1,
            max_messages: usize::MAX,
        },
        TranscriptPageBudget {
            max_events: usize::MAX,
            max_messages: 3,
        },
    ] {
        let (page, _) = store
            .load_session_transcript_page_with_outline("f", None, 20, budget)
            .await
            .unwrap();
        assert_eq!(page.messages.first().unwrap().0, 7, "{budget:?}");
        assert_eq!(page.messages.len(), 2, "{budget:?}");
        assert_eq!(page.next_before_seq, Some(7), "{budget:?}");
        assert_eq!(page.user_offset, 3, "{budget:?}");
    }
    // Callers that ask for N turns keep getting exactly N turns.
    let three = store
        .load_session_transcript_page("f", None, 3)
        .await
        .unwrap();
    assert_eq!(three.messages.first().unwrap().0, 3);
    assert_eq!(three.next_before_seq, Some(3));
    assert_eq!(three.user_offset, 1);
    let all = store
        .load_session_transcript_page("f", None, 20)
        .await
        .unwrap();
    assert_eq!(all.messages.len(), 9);
    assert_eq!(all.next_before_seq, None);
    assert_eq!(all.ui_events.len(), 16);
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn a_transcript_page_reports_where_its_read_spent_time() {
    let (tmp, store) = budgeted_transcript_fixture().await;
    let started = std::time::Instant::now();
    let page = store
        .load_session_transcript_page("f", None, 20)
        .await
        .unwrap();
    let wall_ms = started.elapsed().as_millis() as u64;
    let timings = page.timings;
    // The laps are disjoint stretches of this one read and each rounds down,
    // so together they can never claim more time than the read took.
    let parts = timings.turns_ms
        + timings.outline_messages_ms
        + timings.outline_events_ms
        + timings.messages_ms
        + timings.events_ms
        + timings.extras_ms;
    assert!(
        parts <= wall_ms,
        "{timings:?} adds up to more than {wall_ms} ms"
    );
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn conversation_load_reads_the_event_log_through_its_kind_indexes() {
    let (tmp, store) = budgeted_transcript_fixture().await;
    let plan = |sql: &'static str, binds: usize| {
        let pool = store.pool.clone();
        async move {
            let explain = format!("EXPLAIN QUERY PLAN {sql}");
            let mut query = sqlx::query(&explain);
            for _ in 0..binds {
                query = query.bind("f");
            }
            query
                .fetch_all(&pool)
                .await
                .unwrap()
                .iter()
                .map(|row| row.get::<String, _>("detail"))
                .collect::<Vec<_>>()
                .join(" | ")
        }
    };
    use super::sessions::{
        LATEST_PRESENTATION_SQL, TURN_BOUNDARIES_SQL, TURN_REPLIES_SQL, TURN_USERS_SQL,
        UNDONE_EPOCHS_SQL,
    };
    // A plan that names the primary key instead walks every event of the
    // conversation; that is the regression this guards.
    for (sql, binds, index) in [
        (TURN_USERS_SQL, 1, "INDEX ix_session_ui_events_user"),
        // These two are answered from the index alone. The bundled SQLite
        // does not label that "COVERING" for an index on expressions (newer
        // versions do), so only the index choice is checked here.
        (TURN_REPLIES_SQL, 1, "INDEX ix_session_ui_events_text"),
        (
            TURN_BOUNDARIES_SQL,
            1,
            "INDEX ix_session_ui_events_boundary",
        ),
        (
            LATEST_PRESENTATION_SQL,
            2,
            "INDEX ix_session_ui_events_presentation",
        ),
        (UNDONE_EPOCHS_SQL, 1, "INDEX ix_session_ui_events_undone"),
    ] {
        let detail = plan(sql, binds).await;
        assert!(detail.contains(index), "{sql}\nplanned as: {detail}");
        assert!(!detail.contains("TEMP B-TREE"), "{sql}\nsorts: {detail}");
    }
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn turn_events_merge_users_replies_and_boundaries_in_event_order() {
    let (tmp, store) = budgeted_transcript_fixture().await;
    store
        .append_session_ui_event(
            "f",
            17,
            r#"{"kind":"ToolPresentation","frame_id":"f","presentation_id":"p1","presentation_kind":"mcp_app","payload":{}}"#,
        )
        .await
        .unwrap();
    store
        .append_session_ui_event(
            "f",
            18,
            r#"{"kind":"CompactionUndone","frame_id":"f","epoch":3}"#,
        )
        .await
        .unwrap();
    use super::sessions::TurnEvent;
    let shape = |events: Vec<(i64, TurnEvent)>| {
        events
            .into_iter()
            .map(|(seq, event)| match event {
                TurnEvent::User { text, .. } => format!("{seq}:U:{}", text.unwrap_or_default()),
                TurnEvent::Text { created_at } => format!("{seq}:T:{}", created_at.is_some()),
                TurnEvent::Boundary { message_seq } => format!("{seq}:B:{}", message_seq.unwrap()),
            })
            .collect::<Vec<_>>()
    };
    // Turn 0 of the fixture: user message 1 at events 1-2, reply 2 at 3-4.
    assert_eq!(
        shape(store.turn_events("f", true).await.unwrap())[..4],
        ["1:U:question 0", "2:B:1", "3:T:true", "4:B:2"]
    );
    assert_eq!(
        shape(store.turn_events("f", false).await.unwrap())[..3],
        ["1:U:question 0", "2:B:1", "4:B:2"]
    );
    assert_eq!(store.turn_events("f", true).await.unwrap().len(), 16);
    // The other two kinds are found by their own reads and never mixed in.
    assert!(store
        .load_latest_session_presentation("f", "mcp_app")
        .await
        .unwrap()
        .is_some_and(|event| event.contains("\"p1\"")));
    assert!(store
        .load_latest_session_presentation("f", "other")
        .await
        .unwrap()
        .is_none());
    assert_eq!(store.undone_context_epochs("f").await.unwrap(), [3]);
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn chat_search_text_follows_every_rewrite_of_its_message() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_store_search_text_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = Store::open(&tmp).await.unwrap();
    store.create_project("p", "proj", "").await.unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    let mut bare_tool_call = Message::assistant("");
    bare_tool_call.tool_calls = vec![wisp_llm::ToolCall {
        id: "c1".into(),
        kind: "function".into(),
        function: wisp_llm::FunctionCall {
            name: "read".into(),
            arguments: r#"{"path":"needle.txt"}"#.into(),
        },
    }];
    for (seq, message) in [
        (1, Message::user("needle question")),
        (2, Message::assistant("needle answer")),
        (3, bare_tool_call),
        (4, Message::system("needle system prompt")),
    ] {
        store.append_message("f", seq, &message).await.unwrap();
    }
    let hits = |query: &'static str| {
        let store = store.clone();
        async move {
            store
                .search_project_chats("p", query, None, 50)
                .await
                .unwrap()
                .items
                .into_iter()
                .map(|hit| hit.message_seq)
                .collect::<Vec<_>>()
        }
    };
    let rows = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM message_search_text")
            .fetch_one(&store.pool)
            .await
            .unwrap()
    };
    // A row whose content is not JSON still saves; it just has no text.
    sqlx::query(
        "INSERT INTO messages(id,frame_id,seq,role,content,ts) \
         VALUES('damaged','f',5,'assistant','needle not-json',1)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    // Only messages with searchable text have a row: no bare tool call, no
    // system prompt, no damaged content.
    assert_eq!(rows().await, 2);
    assert_eq!(hits("needle").await, [2, 1]);

    // An in-place content rewrite is searchable under its new text only.
    sqlx::query("UPDATE messages SET content=? WHERE frame_id='f' AND seq=1")
        .bind(serde_json::to_string(&wisp_llm::Content::text("替换后的问题")).unwrap())
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(hits("needle").await, [2]);
    assert_eq!(hits("替换").await, [1]);

    // Renumbering moves the row with its message.
    sqlx::query("UPDATE messages SET seq=seq+10 WHERE frame_id='f'")
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(hits("needle").await, [12]);
    assert_eq!(rows().await, 2);

    // History written before the table existed is backfilled by the migration.
    sqlx::query("DELETE FROM message_search_text")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(hits("needle").await.is_empty());
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(MESSAGE_SEARCH_TEXT_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    Store::migrate(&store.pool).await.unwrap();
    assert_eq!(hits("needle").await, [12]);
    assert_eq!(hits("替换").await, [11]);

    let target = store
        .locate_project_chat_match("p", "f", 12)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.body_prefix, "needle answer");
    assert_eq!(target.peer_count, Some(1));
    // A reader of a database that was never migrated (the read-only native
    // project browser) finds the same messages without the table.
    sqlx::query("ALTER TABLE message_search_text RENAME TO message_search_text_hidden")
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(hits("needle").await, [12]);
    assert_eq!(hits("替换").await, [11]);
    let legacy_target = store
        .locate_project_chat_match("p", "f", 12)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(legacy_target, target);
    sqlx::query("ALTER TABLE message_search_text_hidden RENAME TO message_search_text")
        .execute(&store.pool)
        .await
        .unwrap();

    // A rewind removes the text; deleting the session removes the rest.
    sqlx::query("DELETE FROM messages WHERE frame_id='f' AND seq=12")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(hits("needle").await.is_empty());
    assert_eq!(rows().await, 1);
    store.delete_session("f", "p").await.unwrap();
    assert_eq!(rows().await, 0);
    store.pool.close().await;
    let _ = std::fs::remove_file(&tmp);
}
