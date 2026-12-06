//! The remote commands through `execute`, the way a phone or the relay's
//! page reaches them, against the contract fixtures the iOS and Android
//! tests read.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::collections::BTreeSet;

fn fixture(path: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
    serde_json::from_str(&std::fs::read_to_string(root.join(path)).unwrap()).unwrap()
}

/// Every key `expected` has, `actual` has too, with a value of the same
/// kind, all the way down; a null on either side matches anything. Extra
/// keys are fine: clients ignore what they do not know.
fn has_shape(actual: &Value, expected: &Value, at: &str) {
    match (actual, expected) {
        (_, Value::Null) | (Value::Null, _) => {}
        (Value::Object(actual), Value::Object(expected)) => {
            for (key, value) in expected {
                let found = actual
                    .get(key)
                    .unwrap_or_else(|| panic!("{at}.{key} is missing"));
                has_shape(found, value, &format!("{at}.{key}"));
            }
        }
        (Value::Array(actual), Value::Array(expected)) => {
            if let (Some(actual), Some(expected)) = (actual.first(), expected.first()) {
                has_shape(actual, expected, &format!("{at}[0]"));
            }
        }
        (Value::String(_), Value::String(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::Bool(_), Value::Bool(_)) => {}
        (actual, expected) => panic!("{at}: {actual} is not shaped like {expected}"),
    }
}

/// A request that names no project, as the calendar and the checklist do.
async fn global(server: &Server, command: &str, args: Value) -> Result<Value, String> {
    server
        .dispatch(RemoteRequest {
            nonce: "test".into(),
            seq: 1,
            id: uuid::Uuid::new_v4().to_string(),
            command: command.into(),
            project_id: None,
            args,
        })
        .await
}

async fn open(temp: &Path) -> Server {
    Server::open_with_models(config(temp), models(Arc::new(AtomicUsize::new(0)), false))
        .await
        .unwrap()
}

fn png(width: u32, height: u32, red: u8) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([red, 0, 0, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// The quoted command names in the phones' and the relay page's sources.
fn client_commands() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![root.join("crates/wisp-sync/src/remote.js")];
    let mut folders = vec![
        root.join("apps/ios/WispScience"),
        root.join("apps/ios/Sources"),
        root.join("apps/android/app/src/main"),
        root.join("apps/android/remote/src/main"),
    ];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "swift" || ext == "kt")
            {
                files.push(path);
            }
        }
    }
    let mut names = BTreeSet::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for quoted in text.split('"').skip(1).step_by(2) {
            let command = quoted == "list_projects"
                || (quoted.starts_with("native_") || quoted.starts_with("remote_"))
                    && quoted
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            if command {
                names.insert(quoted.to_owned());
            }
        }
    }
    names
}

#[test]
fn hosts_serve_every_command_the_phones_and_the_relay_page_use() {
    let used = client_commands();
    // The clients' features are spread over these commands; finding far
    // fewer means the scan lost track of them, not that they are gone.
    assert!(used.len() >= 15, "{used:?}");
    for command in &used {
        assert!(
            COMMANDS.contains(&command.as_str()),
            "{command} is used by a client but not served remotely"
        );
    }
    // The shared list is the whole remote surface, on every host.
    assert_eq!(COMMANDS, wisp_dto::remote_access::COMMANDS);
}

#[tokio::test]
async fn remote_research_reads_keep_the_contracts_and_the_privacy_filter() {
    let temp = tempfile::tempdir().unwrap();
    let server = open(temp.path()).await;
    let finding = |title: &str| wisp_dto::ResearchJournalInput {
        title: title.into(),
        body: "Evidence".into(),
        category: "finding".into(),
        occurred_at: 100,
    };
    server
        .add_journal_entry(PROJECT, finding("a finding"))
        .await
        .unwrap();
    let folder = temp.path().join("hidden");
    std::fs::create_dir_all(&folder).unwrap();
    let hidden = server.register_local_project(&folder).await.unwrap();
    server
        .add_journal_entry(&hidden, finding("private"))
        .await
        .unwrap();
    server
        .set_privacy_mode(true, vec![hidden.clone()])
        .await
        .unwrap();

    let month = fixture("native-calendar/v1/month.json");
    let calendar = global(
        &server,
        "native_research_calendar",
        json!({"project_ids": [PROJECT, &hidden], "from": 0, "until": 86400}),
    )
    .await
    .unwrap();
    has_shape(&calendar, &month["result"], "calendar");
    let rows: Vec<wisp_dto::ResearchCalendarProject> = serde_json::from_value(calendar).unwrap();
    // The project hidden for recording is left out, not shown as empty.
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].project_id, PROJECT);
    assert_eq!(rows[0].history.entries[0].title, "a finding");

    let range = fixture("native-journey/v1/range.json");
    let journey = call(
        &server,
        "native_research_journey",
        PROJECT,
        range["args"].clone(),
    )
    .await
    .unwrap();
    has_shape(&journey, &range["result"], "journey");
    let history: wisp_dto::ResearchJourney = serde_json::from_value(journey).unwrap();
    assert_eq!(history.entries[0].title, "a finding");

    // A hidden project's history is not read through the journey either.
    let refused = call(
        &server,
        "native_research_journey",
        &hidden,
        range["args"].clone(),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("unavailable"), "{refused}");
    // At most 32 days, forwards; the calendar names its projects itself.
    for (from, until) in [(0, 0), (1, 0), (0, 33 * 86400), (i64::MIN, i64::MAX)] {
        let args = json!({"from": from, "until": until});
        assert!(call(&server, "native_research_journey", PROJECT, args)
            .await
            .is_err());
    }
    let args = json!({"project_ids": [PROJECT], "from": 0, "until": 86400});
    assert!(call(&server, "native_research_calendar", PROJECT, args)
        .await
        .is_err());
    let many = json!({"project_ids": vec![PROJECT; 101], "from": 0, "until": 86400});
    assert!(global(&server, "native_research_calendar", many)
        .await
        .is_err());
    // Writing history stays on the desktop.
    for command in [
        "native_research_journey_add",
        "native_research_journey_recap",
        "native_research_journey_artifact",
        "native_research_journey_run",
        "native_research_journey_graph",
    ] {
        assert!(call(&server, command, PROJECT, json!({})).await.is_err());
    }
    server.shutdown().await;
}

#[tokio::test]
async fn remote_checklist_sync_keeps_the_contract_and_only_edits_plan_data() {
    let temp = tempfile::tempdir().unwrap();
    let server = open(temp.path()).await;
    let sync = fixture("research-checklist/v1/sync.json");
    // A first pull learns the host's epoch, as a phone does.
    let pulled: wisp_dto::research_checklist::SyncResponse = serde_json::from_value(
        global(
            &server,
            "native_research_checklist_sync",
            json!({"epoch": null, "visibility": null}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let mut args = sync["args"].clone();
    args["epoch"] = json!(pulled.epoch);
    args["visibility"] = json!(pulled.visibility);
    args["cursor"] = json!(pulled.cursor);
    let applied = global(&server, "native_research_checklist_sync", args.clone())
        .await
        .unwrap();
    has_shape(&applied, &sync["result"], "checklist");
    let applied: wisp_dto::research_checklist::SyncResponse =
        serde_json::from_value(applied).unwrap();
    assert_eq!(applied.outcomes[0].status, "applied");
    assert_eq!(applied.items[0].title, "核对样本编号");

    // Global plan data only: no project id, no more than 50 changes, and
    // nothing that would dispatch the plan to a conversation.
    assert!(call(
        &server,
        "native_research_checklist_sync",
        PROJECT,
        args.clone()
    )
    .await
    .is_err());
    let mut many = args.clone();
    many["changes"] = json!(vec![args["changes"][0].clone(); 51]);
    assert!(global(&server, "native_research_checklist_sync", many)
        .await
        .is_err());
    let mut dispatch = args.clone();
    dispatch["session_id"] = json!("cannot-dispatch");
    assert!(global(&server, "native_research_checklist_sync", dispatch)
        .await
        .is_err());
    let mut assigned = args;
    assigned["changes"][0]["project_id"] = json!(PROJECT);
    assert!(global(&server, "native_research_checklist_sync", assigned)
        .await
        .is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn a_remote_queued_message_keeps_its_origin_and_shows_in_the_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let server = open(temp.path()).await;
    let session = call(&server, "native_conversation_create", PROJECT, json!({}))
        .await
        .unwrap();
    let session = session.as_str().unwrap();
    // A turn runs, so what is queued waits.
    server.session(session).live.lock().unwrap().running = true;

    let enqueue = fixture("native-conversations/v1/enqueue.json");
    let mut args = enqueue["args"].clone();
    args["session_id"] = json!(session);
    let queued = call(
        &server,
        "native_conversation_enqueue",
        PROJECT,
        args.clone(),
    )
    .await
    .unwrap();
    has_shape(&queued, &enqueue["result"], "enqueue");
    assert_eq!(queued["message"], enqueue["result"]["message"]);
    let id = queued["id"].as_str().unwrap().to_owned();
    // The same request again is the same message; another under its id is not.
    let again = call(
        &server,
        "native_conversation_enqueue",
        PROJECT,
        args.clone(),
    )
    .await
    .unwrap();
    assert_eq!(again["id"], id.as_str());
    let mut other = args.clone();
    other["message"] = json!("something else");
    assert!(call(&server, "native_conversation_enqueue", PROJECT, other)
        .await
        .is_err());
    // The desktop's own queueing keeps its origin too.
    server
        .queue_message(
            PROJECT,
            dto::SendRequest {
                session_id: session.into(),
                request_id: String::new(),
                message: "from the desktop".into(),
                resume: false,
                resume_after: None,
                attachments: vec![],
                references: vec![],
                acp_agent_id: None,
            },
        )
        .await
        .unwrap();
    let waiting = server.queued_messages(PROJECT, session).await.unwrap();
    assert_eq!(waiting.len(), 2);
    assert_eq!(waiting[0].id.to_string(), id);
    assert_eq!(waiting[0].origin, queue::MessageOrigin::Remote);
    assert_eq!(waiting[1].origin, queue::MessageOrigin::Desktop);
    // It is sent as it would have been sent then: the same origin a remote
    // send starts its turn with.
    assert!(
        waiting[0].origin.turn_origin() == queue::MessageOrigin::Remote.turn_origin(),
        "queued and sent remote messages share one origin"
    );

    let shown = fixture("native-conversations/v1/snapshot-images-queue.json");
    let value = call(
        &server,
        "native_conversation_snapshot",
        PROJECT,
        json!({"session_id": session}),
    )
    .await
    .unwrap();
    has_shape(&value["queue"], &shown["queue"], "queue");
    let snapshot: dto::Snapshot = serde_json::from_value(value).unwrap();
    let queue = snapshot.queue.unwrap();
    assert_eq!(queue.items.len(), 2);
    assert_eq!(queue.items[0].id, id);
    assert_eq!(queue.items[0].state, "queued");
    assert_eq!(queue.items[0].digest, waiting[0].digest());
    assert_eq!(queue.items[0].digest.len(), 64);

    // Only cancelling, and only the message as the client saw it.
    let action = |id: &str, digest: &str, action: Value| json!({"session_id": session, "id": id, "digest": digest, "action": action});
    let digest = queue.items[0].digest.clone();
    for kind in ["cut_in", "move_up", "move_down", "replace"] {
        let args = action(&id, &digest, json!({"kind": kind}));
        assert!(
            call(&server, "native_conversation_queue_action", PROJECT, args)
                .await
                .is_err(),
            "{kind}"
        );
    }
    let edit = action(&id, &digest, json!({"kind": "edit", "message": "rm -rf"}));
    assert!(
        call(&server, "native_conversation_queue_action", PROJECT, edit)
            .await
            .is_err()
    );
    let stale = action(&id, &"0".repeat(64), json!({"kind": "cancel"}));
    assert!(
        call(&server, "native_conversation_queue_action", PROJECT, stale)
            .await
            .is_err()
    );
    let cancelled = call(
        &server,
        "native_conversation_queue_action",
        PROJECT,
        action(&id, &digest, json!({"kind": "cancel"})),
    )
    .await
    .unwrap();
    assert_eq!(cancelled, json!({"session_id": session, "id": id}));
    let gone = call(
        &server,
        "native_conversation_queue_action",
        PROJECT,
        action(&id, &digest, json!({"kind": "cancel"})),
    )
    .await
    .unwrap_err();
    assert!(gone.contains("already started"), "{gone}");
    let left = server.queued_messages(PROJECT, session).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message, "from the desktop");

    // A resumed turn, references and files outside uploads/ are not queued.
    for extra in [
        json!({"resume": true}),
        json!({"references": [{"kind": "session", "id": "x"}]}),
        json!({"attachments": ["data/counts.csv"]}),
        json!({"acp_agent_id": "codex"}),
    ] {
        let mut args = args.clone();
        args["request_id"] = json!(uuid::Uuid::new_v4().to_string());
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(
            call(&server, "native_conversation_enqueue", PROJECT, args)
                .await
                .is_err(),
            "{extra}"
        );
    }
    server.session(session).live.lock().unwrap().running = false;
    server.shutdown().await;
}

#[tokio::test]
async fn a_remote_photo_is_bounded_kept_in_uploads_and_sent_with_a_message() {
    let temp = tempfile::tempdir().unwrap();
    let server = open(temp.path()).await;
    let workspace = config(temp.path()).workspace;
    let session = call(&server, "native_conversation_create", PROJECT, json!({}))
        .await
        .unwrap();
    let session = session.as_str().unwrap();
    let photo = png(8, 6, 40);
    let attach = |base64: String| json!({"session_id": session, "base64": base64});
    let attached = call(
        &server,
        "remote_attach_image",
        PROJECT,
        attach(STANDARD.encode(&photo)),
    )
    .await
    .unwrap();
    has_shape(
        &attached,
        &fixture("native-conversations/v1/attach.json")["result"],
        "attach",
    );
    let saved: dto::ComposerAttachment = serde_json::from_value(attached).unwrap();
    assert!(saved.path.starts_with("uploads/photo-"), "{}", saved.path);
    assert!(saved.path.ends_with(".png"));
    assert_eq!(saved.path, format!("uploads/{}", saved.name));
    let canonical = std::fs::canonicalize(&workspace).unwrap();
    assert_eq!(std::fs::read(canonical.join(&saved.path)).unwrap(), photo);
    // Another in the same second gets a name of its own.
    let second: dto::ComposerAttachment = serde_json::from_value(
        call(
            &server,
            "remote_attach_image",
            PROJECT,
            attach(STANDARD.encode(&photo)),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_ne!(second.path, saved.path);

    // Pictures only, by their bytes, and small; the client names nothing.
    for refused in [
        attach(STANDARD.encode(b"#!/bin/sh\nrm -rf ~")),
        attach(STANDARD.encode(b"<svg xmlns='http://www.w3.org/2000/svg'/>")),
        attach("not base64!".into()),
        attach(STANDARD.encode(vec![0xff; remote_commands::MAX_IMAGE_BYTES + 1])),
        json!({"session_id": session, "base64": STANDARD.encode(&photo), "path": "/etc/passwd"}),
    ] {
        assert!(call(&server, "remote_attach_image", PROJECT, refused)
            .await
            .is_err());
    }

    // The message carries it the way the desktop's does.
    let send = |request: &str, attachments: Value| {
        json!({"session_id": session, "request_id": request, "message": "Look",
               "attachments": attachments})
    };
    for (request, attachments) in [
        ("r1", json!(["data/counts.csv"])),
        ("r2", json!(["uploads/../.env"])),
        ("r3", json!(vec![saved.path.as_str(); 5])),
    ] {
        assert!(call(
            &server,
            "native_conversation_send",
            PROJECT,
            send(request, attachments)
        )
        .await
        .is_err());
    }
    let with_reference = json!({"session_id": session, "request_id": "r4", "message": "x",
                                "references": [{"kind": "session", "id": "x"}]});
    assert!(
        call(&server, "native_conversation_send", PROJECT, with_reference)
            .await
            .is_err()
    );
    call(
        &server,
        "native_conversation_send",
        PROJECT,
        send("r5", json!([&saved.path])),
    )
    .await
    .unwrap();
    let done = wait_for(&server, session, |s| !s.running).await;
    let user = done.items.iter().find(|item| item.role == "user").unwrap();
    assert!(user.text.contains(&saved.path), "{}", user.text);
    server.shutdown().await;
}

#[tokio::test]
async fn remote_pictures_are_bounded_png_thumbnails_of_local_or_captured_images() {
    let temp = tempfile::tempdir().unwrap();
    let server = open(temp.path()).await;
    let workspace = config(temp.path()).workspace;
    let frame = call(&server, "native_conversation_create", PROJECT, json!({}))
        .await
        .unwrap();
    let frame = frame.as_str().unwrap();
    let read_image = |args: Value| call(&server, "native_conversation_image", PROJECT, args);
    let decoded = |value: Value| {
        let content: wisp_dto::FileContent = serde_json::from_value(value).unwrap();
        assert_eq!(content.mime, "image/png");
        assert!(content.text.is_none());
        image::load_from_memory(&STANDARD.decode(content.base64.unwrap()).unwrap()).unwrap()
    };

    std::fs::create_dir_all(workspace.join("figures")).unwrap();
    let wide = png(2400, 1200, 10);
    std::fs::write(workspace.join("figures/wide.png"), &wide).unwrap();
    let value =
        read_image(json!({"session_id": frame, "resource_id": null, "path": "figures/wide.png"}))
            .await
            .unwrap();
    assert_eq!(value["total_bytes"], wide.len());
    let picture = decoded(value);
    assert_eq!((picture.width(), picture.height()), (1024, 512));

    std::fs::write(workspace.join("notes.txt"), "not a picture").unwrap();
    std::fs::create_dir_all(workspace.join(".wisp")).unwrap();
    std::fs::write(workspace.join(".wisp/inside.png"), png(2, 2, 1)).unwrap();
    std::fs::write(temp.path().join("outside.png"), png(2, 2, 1)).unwrap();
    for args in [
        json!({"session_id": frame, "resource_id": null, "path": "notes.txt"}),
        json!({"session_id": frame, "resource_id": null, "path": ".wisp/inside.png"}),
        json!({"session_id": frame, "resource_id": null, "path": "../outside.png"}),
        json!({"session_id": frame, "resource_id": null, "path": "https://example.invalid/a.png"}),
        json!({"session_id": frame, "resource_id": null, "path": null}),
        json!({"session_id": frame, "resource_id": "r", "path": "figures/wide.png"}),
        json!({"session_id": frame, "resource_id": null, "path": "figures/wide.png", "context_id": "ssh:lab"}),
    ] {
        assert!(read_image(args.clone()).await.is_err(), "{args}");
    }

    // A figure bound to a message is always the version captured then.
    let session = Arc::new(Session::default());
    std::fs::write(workspace.join("plot.png"), png(2, 2, 10)).unwrap();
    let (sender, saved) =
        runtime::persisting(&server.0.store, frame, &session, PROJECT, &workspace)
            .await
            .unwrap();
    for message in [
        Message::user("Plot"),
        Message::assistant("![plot](plot.png)"),
    ] {
        sender
            .send(output::PersistedMessage {
                message,
                outcome: None,
            })
            .unwrap();
    }
    drop(sender);
    saved.await.unwrap().unwrap();
    std::fs::write(workspace.join("plot.png"), png(2, 2, 200)).unwrap();
    let page = snapshot(&server, frame).await;
    let link = page
        .items
        .iter()
        .find(|item| item.role == "assistant")
        .unwrap()
        .resources[0]
        .id
        .clone();
    let captured = decoded(
        read_image(json!({"session_id": frame, "resource_id": link, "path": null}))
            .await
            .unwrap(),
    );
    assert_eq!(captured.to_rgba8().get_pixel(0, 0)[0], 10);
    // Another conversation's binding is not this one's.
    let other = call(&server, "native_conversation_create", PROJECT, json!({}))
        .await
        .unwrap();
    assert!(
        read_image(json!({"session_id": other, "resource_id": link, "path": null}))
            .await
            .is_err()
    );
    server.shutdown().await;
}

#[tokio::test]
async fn acp_conversations_are_continued_on_the_desktop_only() {
    let temp = tempfile::tempdir().unwrap();
    let server = open(temp.path()).await;
    let session = call(&server, "native_conversation_create", PROJECT, json!({}))
        .await
        .unwrap();
    let session = session.as_str().unwrap();
    server
        .0
        .store
        .set_frame_acp_agent_selection(session, PROJECT, "external-agent")
        .await
        .unwrap();
    for command in ["native_conversation_send", "native_conversation_enqueue"] {
        let args = json!({"session_id": session, "request_id": "r", "message": "hi"});
        let refused = call(&server, command, PROJECT, args).await.unwrap_err();
        assert!(refused.contains("desktop"), "{command}: {refused}");
    }
    let created = call(
        &server,
        "native_conversation_create",
        PROJECT,
        json!({"acp_agent_id": "codex"}),
    )
    .await;
    assert!(created.is_err());
    assert!(server
        .queued_messages(PROJECT, session)
        .await
        .unwrap()
        .is_empty());
    server.shutdown().await;
}
