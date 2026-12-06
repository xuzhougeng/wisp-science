//! Workspace recovery over fixture workspaces in temporary directories:
//! the scan alone, then through the desktop host.
use super::*;
use crate::Server;
use std::collections::BTreeMap;
use std::sync::Arc;

fn workspace(temp: &tempfile::TempDir, name: &str) -> PathBuf {
    let root = temp.path().join(name);
    std::fs::create_dir_all(root.join(HISTORY_RELATIVE)).unwrap();
    root
}

fn message(role: Role, text: &str, ts: i64) -> Message {
    let mut message = match role {
        Role::User => Message::user(text),
        Role::Assistant => Message::assistant(text),
        Role::System => Message::system(text),
        Role::Tool => Message::tool("call", "read", text),
    };
    message.ts = ts;
    message
}

fn write_archive(root: &Path, name: &str, frame_id: &str, head: i64, messages: Vec<Message>) {
    let body = serde_json::json!({
        "schema_version": 1,
        "frame_id": frame_id,
        "message_head": head,
        "messages": messages,
    });
    std::fs::write(
        root.join(HISTORY_RELATIVE).join(name),
        serde_json::to_vec_pretty(&body).unwrap(),
    )
    .unwrap();
}

fn write_manifest(root: &Path, project_id: &str, name: &str) {
    std::fs::write(
        root.join(".wisp/project.toml"),
        format!("layout_version = 1\nproject_id = \"{project_id}\"\nname = \"{name}\"\n"),
    )
    .unwrap();
}

fn reasons(skipped: &[WorkspaceRecoverySkip]) -> Vec<(&str, Reason)> {
    skipped
        .iter()
        .map(|skip| (skip.source_path.as_str(), skip.reason))
        .collect()
}

/// Every file under `root` with its bytes, except the project database a
/// recovery may add when projects keep their own.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, at: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                let name = relative(root, &path);
                if !name.starts_with(wisp_store::PROJECT_DATABASE)
                    && name != wisp_store::PROJECT_METADATA
                {
                    found.insert(name, std::fs::read(&path).unwrap());
                }
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found);
    found
}

async fn host(temp: &tempfile::TempDir) -> Server {
    Server::open_with_models(
        crate::tests::config(temp.path()),
        crate::tests::models(Arc::default(), false),
    )
    .await
    .unwrap()
}

async fn project_count(server: &Server) -> usize {
    server.0.store.list_projects().await.unwrap().len()
}

// The scan alone.

#[test]
fn scan_deduplicates_frames_and_reports_damaged_archives() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(&temp, "scan");
    write_manifest(&root, "original", "Recovered Study");
    write_archive(
        &root,
        "old.json",
        "frame-1",
        2,
        vec![message(Role::User, "old", 10)],
    );
    write_archive(
        &root,
        "new.json",
        "frame-1",
        4,
        vec![
            message(Role::User, "question", 20),
            message(Role::Assistant, "answer", 30),
        ],
    );
    write_archive(
        &root,
        "other.json",
        "frame-2",
        1,
        vec![message(Role::User, "other", 40)],
    );
    std::fs::write(root.join(HISTORY_RELATIVE).join("broken.json"), b"{").unwrap();

    let scan = scan_workspace(&root).unwrap();
    assert_eq!(scan.summary.suggested_name, "Recovered Study");
    assert_eq!(scan.summary.archive_count, 4);
    assert_eq!(scan.summary.valid_archive_count, 3);
    assert_eq!(scan.summary.recoverable_session_count, 2);
    assert_eq!(scan.summary.message_count, 3);
    assert_eq!(scan.summary.invalid_archive_count, 1);
    assert_eq!(scan.summary.duplicate_archive_count, 1);
    assert_eq!(scan.summary.earliest_message_at, Some(20));
    assert_eq!(scan.summary.latest_message_at, Some(40));
    assert_eq!(scan.manifest_project_id.as_deref(), Some("original"));
    assert_eq!(scan.sessions[0].message_head, 4);
    // The shorter copy is left behind, naming the one that came instead.
    assert_eq!(
        reasons(&scan.skipped),
        [
            (".wisp/history/broken.json", Reason::Damaged),
            (".wisp/history/old.json", Reason::Duplicate),
        ]
    );
    assert_eq!(
        scan.skipped[1].detail.as_deref(),
        Some(".wisp/history/new.json")
    );
}

#[test]
fn scan_recovers_plain_message_arrays_and_deduplicates_exact_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(&temp, "arrays");
    let first = vec![
        message(Role::System, "rules", 0),
        message(Role::User, "question", 10),
        message(Role::Assistant, "answer", 20),
    ];
    let second = vec![message(Role::User, "another question", 30)];
    for (name, messages) in [
        ("session-100.json", first.clone()),
        ("session-101.json", first),
        ("session-200.json", second),
    ] {
        std::fs::write(
            root.join(HISTORY_RELATIVE).join(name),
            serde_json::to_vec_pretty(&messages).unwrap(),
        )
        .unwrap();
    }

    let scan = scan_workspace(&root).unwrap();
    assert_eq!(scan.summary.archive_count, 3);
    assert_eq!(scan.summary.valid_archive_count, 3);
    assert_eq!(scan.summary.recoverable_session_count, 2);
    assert_eq!(scan.summary.message_count, 4);
    assert_eq!(scan.summary.duplicate_archive_count, 1);
    assert_eq!(scan.summary.earliest_message_at, Some(10));
    assert_eq!(scan.summary.latest_message_at, Some(30));
    assert!(scan.sessions.iter().all(|session| session
        .source_frame_id
        .starts_with("message-sha256:")
        && !session.names_frame));
    assert_eq!(
        reasons(&scan.skipped),
        [(".wisp/history/session-101.json", Reason::Duplicate)]
    );
}

#[test]
fn every_kind_of_damaged_archive_is_left_behind_with_its_reason() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(&temp, "damaged");
    let history = root.join(HISTORY_RELATIVE);
    std::fs::write(history.join("a-empty.json"), b"").unwrap();
    std::fs::write(history.join("b-broken.json"), b"{\"schema_version\":").unwrap();
    std::fs::write(history.join("c-object.json"), br#"{"hello":"world"}"#).unwrap();
    let future = serde_json::json!({
        "schema_version": 2,
        "frame_id": "f",
        "message_head": 1,
        "messages": [message(Role::User, "q", 1)],
    });
    std::fs::write(history.join("d-future.json"), future.to_string()).unwrap();
    write_archive(
        &root,
        "e-no-head.json",
        "f",
        0,
        vec![message(Role::User, "q", 1)],
    );
    write_archive(
        &root,
        "f-no-user.json",
        "g",
        1,
        vec![message(Role::Assistant, "only me", 1)],
    );
    std::fs::write(history.join("g-empty-array.json"), b"[]").unwrap();
    std::fs::create_dir_all(history.join("h-folder.json")).unwrap();
    std::fs::write(history.join("notes.txt"), b"not an archive").unwrap();

    let scan = scan_workspace(&root).unwrap();
    assert_eq!(scan.summary.archive_count, 8);
    assert_eq!(scan.summary.invalid_archive_count, 8);
    assert_eq!(scan.summary.recoverable_session_count, 0);
    assert!(scan.sessions.is_empty());
    assert_eq!(
        reasons(&scan.skipped),
        [
            (".wisp/history/a-empty.json", Reason::Unreadable),
            (".wisp/history/b-broken.json", Reason::Damaged),
            (".wisp/history/c-object.json", Reason::Damaged),
            (".wisp/history/d-future.json", Reason::UnsupportedVersion),
            (".wisp/history/e-no-head.json", Reason::Damaged),
            (".wisp/history/f-no-user.json", Reason::NoUserMessage),
            (".wisp/history/g-empty-array.json", Reason::NoUserMessage),
            (".wisp/history/h-folder.json", Reason::Unreadable),
        ]
    );
}

#[cfg(unix)]
#[test]
fn linked_archives_and_a_linked_history_folder_are_not_followed() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside.json");
    std::fs::write(
        &outside,
        serde_json::to_vec(&vec![message(Role::User, "elsewhere", 1)]).unwrap(),
    )
    .unwrap();
    let root = workspace(&temp, "links");
    std::os::unix::fs::symlink(&outside, root.join(HISTORY_RELATIVE).join("link.json")).unwrap();
    let scan = scan_workspace(&root).unwrap();
    assert_eq!(
        reasons(&scan.skipped),
        [(".wisp/history/link.json", Reason::Unreadable)]
    );

    let linked = temp.path().join("linked");
    std::fs::create_dir_all(linked.join(".wisp")).unwrap();
    std::os::unix::fs::symlink(root.join(HISTORY_RELATIVE), linked.join(HISTORY_RELATIVE)).unwrap();
    let error = scan_workspace(&linked).err().unwrap();
    assert_eq!(error.to_string(), HISTORY_NOT_FOLDER);
}

#[test]
fn a_folder_without_history_or_that_is_gone_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(
        scan_workspace(&plain).err().unwrap().to_string(),
        NO_HISTORY
    );
    assert_eq!(
        scan_workspace(&temp.path().join("gone"))
            .err()
            .unwrap()
            .to_string(),
        INVALID_WORKSPACE
    );
    let file = temp.path().join("file.txt");
    std::fs::write(&file, b"x").unwrap();
    assert_eq!(
        scan_workspace(&file).err().unwrap().to_string(),
        INVALID_WORKSPACE
    );
}

#[test]
fn an_empty_history_previews_nothing_to_recover() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(&temp, "empty");
    let scan = scan_workspace(&root).unwrap();
    assert_eq!(scan.summary.archive_count, 0);
    assert_eq!(scan.summary.recoverable_session_count, 0);
    assert_eq!(scan.summary.message_count, 0);
    assert_eq!(scan.summary.earliest_message_at, None);
    assert_eq!(scan.summary.latest_message_at, None);
    assert!(scan.sessions.is_empty() && scan.skipped.is_empty());
}

#[test]
fn writable_probe_closes_and_removes_its_marker() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(&temp, "writable");
    probe_workspace_writable(&root).unwrap();
    assert!(std::fs::read_dir(&root).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".wisp-recovery-write-test-")
    }));
}

#[test]
fn titles_are_the_first_user_message_on_one_short_line() {
    let long = "word ".repeat(40);
    assert_eq!(
        title(&[
            message(Role::System, "rules", 0),
            message(Role::User, "  Plot the\n  growth curves ", 1),
        ]),
        "Plot the growth curves"
    );
    let cut = title(&[message(Role::User, &long, 1)]);
    assert_eq!(cut.chars().count(), TITLE_CHARS);
    assert!(cut.ends_with('…'));
}

#[test]
fn names_are_checked_as_a_new_projects_are() {
    assert_eq!(project_name("  Study ").unwrap(), "Study");
    assert_eq!(
        project_name("   ").err().unwrap().to_string(),
        NAME_REQUIRED
    );
    assert!(project_name("two\nlines").is_err());
    assert!(project_name(&"x".repeat(PROJECT_NAME_LIMIT + 1)).is_err());
}

#[test]
fn same_workspace_path_resolves_spellings() {
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(&temp, "spelt");
    assert!(same_workspace_path(&root, &root.join(".wisp").join("..")));
    assert!(!same_workspace_path(&root, &temp.path().join("other")));
}

// Through the desktop host.

#[tokio::test]
async fn nothing_recoverable_previews_and_refuses_without_registering() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let before = project_count(&server).await;
    let root = workspace(&temp, "nothing");
    std::fs::write(root.join(HISTORY_RELATIVE).join("broken.json"), b"[").unwrap();

    let preview = server.preview_workspace_recovery(&root).await.unwrap();
    assert!(preview.sessions.is_empty());
    assert_eq!(preview.summary.recoverable_session_count, 0);
    assert_eq!(
        reasons(&preview.skipped),
        [(".wisp/history/broken.json", Reason::Damaged)]
    );
    let error = server
        .recover_workspace(&root, "Nothing")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), NOTHING_TO_RECOVER);
    assert_eq!(project_count(&server).await, before);
}

#[tokio::test]
async fn recoverable_conversations_come_back_and_the_archives_are_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let root = workspace(&temp, "study");
    write_manifest(&root, "original", "Growth study");
    write_archive(
        &root,
        "one.json",
        "frame-1",
        2,
        vec![
            message(Role::User, "Fit the growth curve", 10),
            message(Role::Assistant, "Done", 20),
        ],
    );
    std::fs::write(
        root.join(HISTORY_RELATIVE).join("two.json"),
        serde_json::to_vec(&vec![message(Role::User, "Plot it", 30)]).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join(HISTORY_RELATIVE).join("bad.json"), b"nope").unwrap();
    std::fs::write(root.join("data.csv"), b"t,od\n0,0.1\n").unwrap();
    let before = files(&root);

    let preview = server.preview_workspace_recovery(&root).await.unwrap();
    assert_eq!(preview.summary.suggested_name, "Growth study");
    assert_eq!(preview.summary.recoverable_session_count, 2);
    let titles: Vec<_> = preview.sessions.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Fit the growth curve", "Plot it"]);
    assert_eq!(
        reasons(&preview.skipped),
        [(".wisp/history/bad.json", Reason::Damaged)]
    );
    // The preview wrote nothing anywhere.
    assert_eq!(files(&root), before);

    let result = server.recover_workspace(&root, " Growth ").await.unwrap();
    assert_eq!(result.project_id, "original");
    assert_eq!(result.project_name, "Growth");
    assert_eq!(result.recovered_session_count, 2);
    assert_eq!(result.message_count, 3);
    assert_eq!(result.invalid_archive_count, 1);
    let store = &server.0.store;
    let (name, workspace_dir) = store.get_project("original").await.unwrap().unwrap();
    assert_eq!(name, "Growth");
    assert!(same_workspace_path(Path::new(&workspace_dir), &root));
    let sessions = store.list_sessions("original").await.unwrap();
    assert_eq!(sessions.len(), 2);
    let mut texts = Vec::new();
    for session in &sessions {
        for message in store.load_messages(&session.0).await.unwrap() {
            texts.push(message.content.as_text());
        }
    }
    texts.sort();
    assert_eq!(texts, ["Done", "Fit the growth curve", "Plot it"]);
    // Every archive, the manifest and the data are as they were, and no
    // write probe is left.
    assert_eq!(files(&root), before);

    // Recovering the folder again is refused: it is a project now, so its
    // conversations are not copied a second time.
    let again = server.preview_workspace_recovery(&root).await.unwrap_err();
    assert_eq!(again.to_string(), REGISTERED);
    let again = server.recover_workspace(&root, "Again").await.unwrap_err();
    assert_eq!(again.to_string(), REGISTERED);
    assert_eq!(store.list_sessions("original").await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_registered_folder_or_one_with_project_storage_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let root = workspace(&temp, "registered");
    write_archive(&root, "one.json", "f", 1, vec![message(Role::User, "q", 1)]);
    server.register_local_project(&root).await.unwrap();
    assert_eq!(
        server
            .preview_workspace_recovery(&root)
            .await
            .unwrap_err()
            .to_string(),
        REGISTERED
    );

    let own = workspace(&temp, "own-database");
    write_archive(&own, "one.json", "f", 1, vec![message(Role::User, "q", 1)]);
    std::fs::write(own.join(wisp_store::PROJECT_METADATA), b"{}").unwrap();
    assert_eq!(
        server
            .preview_workspace_recovery(&own)
            .await
            .unwrap_err()
            .to_string(),
        HAS_PROJECT_STORAGE
    );
    assert_eq!(
        server
            .recover_workspace(&own, "Own")
            .await
            .unwrap_err()
            .to_string(),
        HAS_PROJECT_STORAGE
    );
}

#[tokio::test]
async fn a_conversation_still_in_a_project_here_is_not_copied_again() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let store = &server.0.store;
    let elsewhere = temp.path().join("moved-from");
    std::fs::create_dir_all(&elsewhere).unwrap();
    store
        .create_project("kept", "Kept study", elsewhere.to_str().unwrap())
        .await
        .unwrap();
    store
        .create_frame("frame-here", "kept", "OPERON", "model")
        .await
        .unwrap();
    let root = workspace(&temp, "copy");
    write_archive(
        &root,
        "here.json",
        "frame-here",
        1,
        vec![message(Role::User, "already here", 1)],
    );
    write_archive(
        &root,
        "lost.json",
        "frame-lost",
        1,
        vec![message(Role::User, "only in the archive", 2)],
    );

    let preview = server.preview_workspace_recovery(&root).await.unwrap();
    assert_eq!(preview.summary.recoverable_session_count, 1);
    assert_eq!(preview.summary.message_count, 1);
    assert_eq!(preview.sessions[0].source_path, ".wisp/history/lost.json");
    assert_eq!(
        reasons(&preview.skipped),
        [(".wisp/history/here.json", Reason::AlreadyPresent)]
    );
    assert_eq!(preview.skipped[0].detail.as_deref(), Some("Kept study"));

    let result = server.recover_workspace(&root, "Copy").await.unwrap();
    assert_eq!(result.recovered_session_count, 1);
    let sessions = store.list_sessions(&result.project_id).await.unwrap();
    assert_eq!(sessions.len(), 1);
    let messages = store.load_messages(&sessions[0].0).await.unwrap();
    assert_eq!(messages[0].content.as_text(), "only in the archive");
    // The project it was in keeps it, once.
    assert_eq!(
        store
            .frame_project_id("frame-here")
            .await
            .unwrap()
            .as_deref(),
        Some("kept")
    );
}

#[tokio::test]
async fn a_recovery_failing_part_way_leaves_no_project_and_the_archives_as_they_were() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let store = &server.0.store;
    // A provenance row that collides with the second conversation: the
    // first conversation and the project are inserted before it fails.
    let decoy = temp.path().join("decoy");
    std::fs::create_dir_all(&decoy).unwrap();
    store
        .create_recovered_workspace_project(
            "decoy",
            "Decoy",
            decoy.to_str().unwrap(),
            "model",
            &[RecoveredWorkspaceSession {
                source_session_id: "workspace-history:original:frame-2".into(),
                source_path: ".wisp/history/x.json".into(),
                messages: vec![Message::user("decoy")],
                created_at: 1,
                updated_at: 1,
            }],
        )
        .await
        .unwrap();
    let before_projects = project_count(&server).await;
    let root = workspace(&temp, "interrupted");
    write_manifest(&root, "original", "Interrupted");
    write_archive(
        &root,
        "a.json",
        "frame-1",
        1,
        vec![message(Role::User, "first", 1)],
    );
    write_archive(
        &root,
        "b.json",
        "frame-2",
        1,
        vec![message(Role::User, "second", 2)],
    );
    let before = files(&root);

    assert_eq!(
        server
            .preview_workspace_recovery(&root)
            .await
            .unwrap()
            .sessions
            .len(),
        2
    );
    let error = server
        .recover_workspace(&root, "Interrupted")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), SAVE_FAILED);
    assert!(store.get_project("original").await.unwrap().is_none());
    assert!(store.list_sessions("original").await.unwrap().is_empty());
    assert_eq!(project_count(&server).await, before_projects);
    assert_eq!(files(&root), before);
    // The folder is still not a project, so it can be tried again.
    assert!(server.preview_workspace_recovery(&root).await.is_ok());
}

#[tokio::test]
async fn the_manifest_id_gives_way_to_a_new_one_when_it_is_taken() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let store = &server.0.store;
    let other = temp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    store
        .create_project("original", "Existing", other.to_str().unwrap())
        .await
        .unwrap();
    let root = workspace(&temp, "taken");
    write_manifest(&root, "original", "Taken");
    write_archive(
        &root,
        "one.json",
        "f",
        1,
        vec![message(Role::User, "q", 10)],
    );

    let result = server.recover_workspace(&root, "Taken").await.unwrap();
    assert_ne!(result.project_id, "original");
    assert_eq!(
        store.list_sessions(&result.project_id).await.unwrap().len(),
        1
    );
    assert_eq!(
        store.get_project("original").await.unwrap().unwrap().0,
        "Existing"
    );
}

#[tokio::test]
async fn a_folder_holding_or_inside_the_host_data_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let server = host(&temp).await;
    let inside = server.0.config.data.join("recover-me");
    std::fs::create_dir_all(inside.join(HISTORY_RELATIVE)).unwrap();
    assert_eq!(
        server
            .preview_workspace_recovery(&inside)
            .await
            .unwrap_err()
            .to_string(),
        IN_DATA
    );
}
