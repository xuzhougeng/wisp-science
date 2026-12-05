//! Native prompt admission and reference services -> actual ACP wire messages.
use super::*;
use std::time::Duration;
use wisp_dto::ComposerReferenceArg as Reference;

fn peer(temp: &Path) -> std::path::PathBuf {
    let source = temp.join("prompt-fixture.rs");
    let program = temp.join(format!("prompt-fixture{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, include_str!("../tests/fixtures/prompt_acp.rs")).unwrap();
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
    program
}

async fn use_peer(server: &Server, project: &str, frame: &str, program: &Path, log: &Path) {
    let agent = server
        .save_acp_agent(desktop::AcpAgent {
            label: "Offline reference agent".into(),
            command: program.to_string_lossy().into(),
            args: vec![log.to_string_lossy().into()],
            ..Default::default()
        })
        .await
        .unwrap();
    server
        .set_conversation_options(
            project,
            frame,
            desktop::ConversationOptions {
                acp_agent: agent,
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

fn request(frame: &str, id: &str) -> dto::SendRequest {
    dto::SendRequest {
        session_id: frame.into(),
        request_id: id.into(),
        message: "Inspect the selected context".into(),
        resume: false,
        resume_after: None,
        attachments: vec![],
        references: vec![],
        acp_agent_id: None,
    }
}

fn wire(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn finished(server: &Server, project: &str, frame: &str) -> dto::Snapshot {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let snapshot: dto::Snapshot = serde_json::from_value(
                call(
                    server,
                    "native_conversation_snapshot",
                    project,
                    json!({"session_id":frame}),
                )
                .await
                .unwrap(),
            )
            .unwrap();
            if !snapshot.running {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn acp_exploration_guard_blocks_new_existing_and_queued_prompts_before_hooks() {
    let temp = tempfile::tempdir().unwrap();
    let program = peer(temp.path());
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let source = create(&server).await;
    server
        .send(PROJECT, request(&source, "source"))
        .await
        .unwrap();
    turn_done(&server, &source).await;
    let existing = create(&server).await;
    let existing_log = temp.path().join("existing.jsonl");
    use_peer(&server, PROJECT, &existing, &program, &existing_log).await;
    server
        .send(PROJECT, request(&existing, "before"))
        .await
        .unwrap();
    assert!(finished(&server, PROJECT, &existing).await.error.is_none());
    let before = wire(&existing_log);
    let fresh = create(&server).await;
    let fresh_log = temp.path().join("fresh.jsonl");
    use_peer(&server, PROJECT, &fresh, &program, &fresh_log).await;
    let candidate = server
        .start_exploration(PROJECT, &source, None, "Try A")
        .await
        .unwrap();
    for frame in [&fresh, &existing] {
        let snapshot = finished(&server, PROJECT, frame).await;
        assert!(snapshot.acp_agent_id.is_some());
        let state = snapshot.exploration.unwrap();
        assert_eq!(
            state.round_source_frame_id.as_deref(),
            Some(source.as_str())
        );
        assert!(!state.source_frozen);
        assert!(state.summary.is_none());
    }

    // Even unrestricted/plan-first ACP prompts must be refused before hooks,
    // accepting a turn, starting a process or reusing a live session.
    server
        .set_command_hooks(vec![command_hook(
            wisp_dto::HookEvent::UserPromptSubmit,
            "",
            "exit 2",
        )])
        .await
        .unwrap();
    for frame in [&fresh, &existing] {
        let mut options = server.stored_options(frame).await.unwrap();
        server
            .set_session_permission(PROJECT, frame, true)
            .await
            .unwrap();
        options.plan_first = true;
        server
            .set_conversation_options(PROJECT, frame, options)
            .await
            .unwrap();
        let error = server
            .send(PROJECT, request(frame, "during"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("exploration_mainline_frozen:"), "{error}");
        assert!(server
            .0
            .store
            .server_turn_request(frame, "during")
            .await
            .unwrap()
            .is_none());
        assert!(!server.session(frame).live.lock().unwrap().running);
    }
    assert_eq!(wire(&existing_log), before);
    assert!(!fresh_log.exists());
    assert!(server
        .0
        .store
        .get_acp_session(&fresh)
        .await
        .unwrap()
        .is_none());
    assert!(server
        .0
        .store
        .load_messages(&fresh)
        .await
        .unwrap()
        .is_empty());

    // Queued delivery rechecks admission and retains the refused message.
    let queued = server
        .session(&existing)
        .queue
        .lock()
        .unwrap()
        .push(PROJECT, "waiting", vec![], vec![])
        .unwrap();
    let error = server
        .send_queued_now(PROJECT, &existing)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("exploration_mainline_frozen:"), "{error}");
    assert_eq!(
        server.queued_messages(PROJECT, &existing).await.unwrap()[0].id,
        queued
    );
    server
        .take_queued(PROJECT, &existing, queued)
        .await
        .unwrap();

    // A stale/imported binding must not bypass the unsupported exploration
    // boundary, even though the normal selection API refuses such a binding.
    let mut binding = server
        .0
        .store
        .get_acp_session(&existing)
        .await
        .unwrap()
        .unwrap();
    binding.frame_id = candidate.session.clone();
    binding.agent_session_id = "unsupported-candidate".into();
    server.0.store.save_acp_session(&binding).await.unwrap();
    let error = server
        .send(PROJECT, request(&candidate.session, "candidate"))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("exploration_acp_unsupported:"), "{error}");
    assert_eq!(wire(&existing_log), before);
    server.set_command_hooks(vec![]).await.unwrap();
    // Native Wisp conversations remain usable with the project's read-only
    // tool policy; the restriction belongs to ACP's externally owned tools.
    let native = create(&server).await;
    server
        .send(PROJECT, request(&native, "native"))
        .await
        .unwrap();
    let native = finished(&server, PROJECT, &native).await;
    assert!(native.error.is_none());
    assert!(native.acp_agent_id.is_none());
    assert_eq!(
        native.exploration.unwrap().round_source_frame_id.as_deref(),
        Some(source.as_str())
    );

    server
        .abandon_exploration_round(PROJECT, &source)
        .await
        .unwrap();
    for frame in [&fresh, &existing] {
        server
            .send(PROJECT, request(frame, "during"))
            .await
            .unwrap();
        let snapshot = finished(&server, PROJECT, frame).await;
        assert!(snapshot.error.is_none());
        assert!(snapshot.exploration.is_none());
    }
    assert_eq!(
        wire(&existing_log)
            .iter()
            .filter(|row| row["method"] == "session/new")
            .count(),
        1
    );
    assert_eq!(
        wire(&existing_log)
            .iter()
            .filter(|row| row["method"] == "session/prompt")
            .count(),
        2
    );
    assert_eq!(
        wire(&fresh_log)
            .iter()
            .filter(|row| row["method"] == "session/prompt")
            .count(),
        1
    );
    server.shutdown().await;
}

#[tokio::test]
async fn acp_exploration_guard_holds_project_activity_during_prompt_hooks() {
    let temp = tempfile::tempdir().unwrap();
    let program = peer(temp.path());
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let source = create(&server).await;
    server
        .send(PROJECT, request(&source, "source"))
        .await
        .unwrap();
    turn_done(&server, &source).await;
    let frame = create(&server).await;
    let log = temp.path().join("wire.jsonl");
    use_peer(&server, PROJECT, &frame, &program, &log).await;
    let marker = temp.path().join("hook waiting");
    let release = temp.path().join("hook release");
    let quote = |path: &Path| {
        let path = path.to_string_lossy();
        if cfg!(windows) {
            format!("'{}'", path.replace('\'', "''"))
        } else {
            format!("'{}'", path.replace('\'', "'\"'\"'"))
        }
    };
    let command = format!(
        "{}{} --block-hook {} {}",
        if cfg!(windows) { "& " } else { "" },
        quote(&program),
        quote(&marker),
        quote(&release)
    );
    server
        .set_command_hooks(vec![command_hook(
            wisp_dto::HookEvent::UserPromptSubmit,
            "",
            &command,
        )])
        .await
        .unwrap();
    let sending = server.clone();
    let prompt = request(&frame, "preparing");
    let task = tokio::spawn(async move { sending.send(PROJECT, prompt).await });
    let entered = tokio::time::timeout(Duration::from_secs(10), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    // Always release the external fixture before assertions, even on failure.
    let attempted = server
        .start_exploration(PROJECT, &source, None, "Must wait")
        .await;
    std::fs::write(&release, "go").unwrap();
    let sent = task.await.unwrap();
    entered.expect("the prompt hook must run");
    let error = attempted.unwrap_err().to_string();
    assert!(error.contains("exploration_source_busy"), "{error}");
    sent.unwrap();
    assert!(finished(&server, PROJECT, &frame).await.error.is_none());
    server.set_command_hooks(vec![]).await.unwrap();
    server
        .start_exploration(PROJECT, &source, None, "After the turn")
        .await
        .unwrap();
    server
        .abandon_exploration_round(PROJECT, &source)
        .await
        .unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn acp_references_reach_the_agent_as_links_and_turn_scoped_text() {
    let temp = tempfile::tempdir().unwrap();
    let program = peer(temp.path());
    let log = temp.path().join("wire.jsonl");
    let mut cfg = config(temp.path());
    cfg.model = None;
    let calls = Arc::new(AtomicUsize::new(0));
    let server = Server::open_with_models(cfg, models(calls.clone(), false))
        .await
        .unwrap();
    let root = temp.path().join("lab");
    std::fs::create_dir_all(root.join("skills/demo")).unwrap();
    let filename = "图 counts #1%.csv";
    std::fs::write(root.join(filename), "PRIVATE FILE BYTES NOT PROMPT TEXT").unwrap();
    std::fs::write(
        root.join("skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: Inspect counts\n---\nAlways report medians.\n",
    )
    .unwrap();
    let project = server.register_local_project(&root).await.unwrap();
    let frame = server.create_conversation(&project).await.unwrap();
    use_peer(&server, &project, &frame, &program, &log).await;
    server
        .save_ssh_host(desktop::SshHostRow {
            alias: "fixture".into(),
            host_name: "unused.invalid".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let store = &server.0.store;
    store
        .save_artifact("counts", &project, &frame, filename, "text/csv", filename)
        .await
        .unwrap();
    let other = temp.path().join("field");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("result.txt"), "FOREIGN FILE BYTES").unwrap();
    let elsewhere = server.register_local_project(&other).await.unwrap();
    let prior = server.create_conversation(&elsewhere).await.unwrap();
    store
        .append_message(&prior, 1, &Message::user("Earlier observation"))
        .await
        .unwrap();
    store
        .save_artifact(
            "elsewhere",
            &elsewhere,
            &prior,
            "result.txt",
            "text/plain",
            "result.txt",
        )
        .await
        .unwrap();
    store
        .save_artifact(
            "escaping",
            &project,
            &frame,
            "escape",
            "text/plain",
            "../field/result.txt",
        )
        .await
        .unwrap();
    // Invalid references are refused before admission or process launch. A
    // context listed first must not become selected on a failed resolution.
    for reference in [
        Reference::Artifact {
            id: "missing".into(),
        },
        Reference::Artifact {
            id: "escaping".into(),
        },
        Reference::Skill {
            name: "missing".into(),
        },
        Reference::Workflow {
            id: "missing".into(),
        },
        Reference::Runtime {
            context_id: "local".into(),
            language: "julia".into(),
        },
        Reference::Session {
            id: "missing".into(),
        },
        Reference::Session { id: prior.clone() }, // no Reader model is configured
    ] {
        let mut bad = request(&frame, "invalid");
        bad.references = vec![
            Reference::Context {
                id: "ssh:fixture".into(),
            },
            reference,
        ];
        assert!(server.send(&project, bad).await.is_err());
        assert!(!store
            .session_execution_context_enabled(&frame, "ssh:fixture")
            .await
            .unwrap());
        assert!(store
            .server_turn_request(&frame, "invalid")
            .await
            .unwrap()
            .is_none());
    }
    for path in [
        "missing.txt",
        "../field/result.txt",
        ".wisp/secret",
        "skills",
    ] {
        let mut bad = request(&frame, "invalid-file");
        bad.attachments.push(path.into());
        assert!(server.send(&project, bad).await.is_err());
    }
    assert!(!log.exists());
    assert!(store.get_acp_session(&frame).await.unwrap().is_none());
    let workflow = server.workflows().await.unwrap().remove(0);
    let mut selected = request(&frame, "selected");
    selected.attachments = vec![filename.into(), filename.into()];
    selected.references = vec![
        Reference::Artifact {
            id: "counts".into(),
        },
        Reference::Artifact {
            id: "counts".into(),
        },
        Reference::Artifact {
            id: "elsewhere".into(),
        },
        Reference::Skill {
            name: "demo".into(),
        },
        Reference::Skill {
            name: "demo".into(),
        },
        Reference::Context {
            id: "ssh:fixture".into(),
        },
        Reference::Runtime {
            context_id: "local".into(),
            language: "python".into(),
        },
        Reference::Workflow {
            id: workflow.id.clone(),
        },
    ];
    server.send(&project, selected).await.unwrap();
    let done = finished(&server, &project, &frame).await;
    assert!(done.error.is_none(), "{:?}", done.error);
    let wire_first = wire(&log);
    let prompt = wire_first
        .iter()
        .find(|row| row["method"] == "session/prompt")
        .unwrap();
    let blocks = prompt["params"]["prompt"].as_array().unwrap();
    let links: Vec<_> = blocks
        .iter()
        .filter(|b| b["type"] == "resource_link")
        .collect();
    assert_eq!(
        links.len(),
        2,
        "duplicate attachment/artifact paths must share one link"
    );
    for (link, expected) in links
        .iter()
        .zip([root.join(filename), other.join("result.txt")])
    {
        let uri = url::Url::parse(link["uri"].as_str().unwrap()).unwrap();
        assert_eq!(uri.scheme(), "file");
        assert_eq!(
            std::fs::canonicalize(uri.to_file_path().unwrap()).unwrap(),
            std::fs::canonicalize(expected).unwrap()
        );
    }
    assert_eq!(links[0]["name"], filename);
    assert!(links[0]["uri"].as_str().unwrap().contains("%23"));
    let text = blocks
        .iter()
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.matches("Always report medians.").count(), 1);
    assert!(text.contains("context_id: ssh:fixture"));
    assert!(text.contains("python runtime"));
    assert!(text.contains(&format!("Template id: {}", workflow.id)));
    assert!(!text.contains("PRIVATE FILE BYTES") && !text.contains("FOREIGN FILE BYTES"));
    assert!(store
        .session_execution_context_enabled(&frame, "ssh:fixture")
        .await
        .unwrap());
    let saved_user = done.items.iter().find(|row| row.role == "user").unwrap();
    assert!(saved_user.attachments.iter().any(|path| path == filename));
    assert!(!saved_user.text.contains("Always report medians"));
    server
        .send(&project, request(&frame, "plain"))
        .await
        .unwrap();
    assert!(finished(&server, &project, &frame).await.error.is_none());
    let wire = wire(&log);
    assert_eq!(
        wire.iter()
            .filter(|row| row["method"] == "session/new")
            .count(),
        1
    );
    let prompts: Vec<_> = wire
        .iter()
        .filter(|row| row["method"] == "session/prompt")
        .collect();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1]["params"]["prompt"].as_array().unwrap().len(), 1);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "file/skill references require no native model"
    );
    server.shutdown().await;
}

#[derive(Clone, Default)]
struct Reader {
    calls: Arc<AtomicUsize>,
    hold: Arc<AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
}
#[async_trait]
impl Provider for Reader {
    fn name(&self) -> &str {
        "offline"
    }
    fn model(&self) -> &str {
        "offline"
    }
    async fn complete(&self, _: &[Message], _: &[ToolSchema]) -> wisp_llm::Result<Completion> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.hold.load(Ordering::Relaxed) {
            self.entered.notify_one();
            return std::future::pending().await;
        }
        Ok(Completion { content:r#"{"summary":"observed","evidence":[{"message_seq":1,"quote":"original counts","why":"relevant"}]}"#.into(), finish_reason:Some("stop".into()), ..Default::default() })
    }
    async fn stream(
        &self,
        _: &[Message],
        _: &[ToolSchema],
        _: &mut dyn StreamSink,
    ) -> wisp_llm::Result<Completion> {
        panic!("The ACP conversation must not use the native chat model")
    }
}

#[tokio::test]
async fn acp_references_forward_reader_evidence_and_cancel_before_agent_launch() {
    let temp = tempfile::tempdir().unwrap();
    let program = peer(temp.path());
    let log = temp.path().join("wire.jsonl");
    let reader = Reader::default();
    let fixture = reader.clone();
    let factory: ModelFactory = Arc::new(move |_| Box::new(fixture.clone()));
    let server = Server::open_with_models(config(temp.path()), factory)
        .await
        .unwrap();
    let previous = create(&server).await;
    server
        .0
        .store
        .append_message(&previous, 1, &Message::user("See the original counts"))
        .await
        .unwrap();
    let frame = create(&server).await;
    use_peer(&server, PROJECT, &frame, &program, &log).await;
    let mut selected = request(&frame, "reader");
    selected.references = vec![
        Reference::Session {
            id: previous.clone(),
        },
        Reference::Session { id: previous },
    ];
    server
        .set_privacy_mode(true, vec![PROJECT.into()])
        .await
        .unwrap();
    assert!(server.send(PROJECT, selected.clone()).await.is_err());
    assert!(!log.exists());
    server.set_privacy_mode(false, vec![]).await.unwrap();
    server.send(PROJECT, selected.clone()).await.unwrap();
    assert!(finished(&server, PROJECT, &frame).await.error.is_none());
    let wire = wire(&log);
    let prompt = wire
        .iter()
        .find(|row| row["method"] == "session/prompt")
        .unwrap();
    let blocks = prompt["params"]["prompt"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0]["type"], "text");
    let evidence = blocks[0]["text"].as_str().unwrap();
    assert!(
        evidence.contains("Reader project search") && evidence.contains("original counts"),
        "{evidence}"
    );
    assert_eq!(reader.calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        server
            .latest_swarm_progress(PROJECT, &frame)
            .await
            .unwrap()
            .unwrap()
            .total,
        1
    );
    let cancelled = create(&server).await;
    let cancelled_log = temp.path().join("cancelled.jsonl");
    use_peer(&server, PROJECT, &cancelled, &program, &cancelled_log).await;
    selected.session_id = cancelled.clone();
    selected.request_id = "cancelled-reader".into();
    reader.hold.store(true, Ordering::Relaxed);
    server.send(PROJECT, selected).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), reader.entered.notified())
        .await
        .unwrap();
    call(
        &server,
        "native_conversation_stop",
        PROJECT,
        json!({"session_id":cancelled}),
    )
    .await
    .unwrap();
    let stopped = finished(&server, PROJECT, &cancelled).await;
    assert!(stopped.error.is_some());
    assert!(
        !cancelled_log.exists(),
        "Stop during reference retrieval must not launch an ACP process"
    );
    assert!(server
        .0
        .store
        .get_acp_session(&cancelled)
        .await
        .unwrap()
        .is_none());
    server.shutdown().await;
}
