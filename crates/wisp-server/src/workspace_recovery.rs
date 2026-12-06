//! Recovering conversations from a workspace folder that is not a project
//! here, ported from the WebView's `src-tauri/src/workspace_session_recovery.rs`.
//!
//! A workspace keeps its compaction snapshots and exploration context
//! checkpoints in `.wisp/history/*.json`. They are not a project database, so
//! recovery brings back only their message timelines, as new conversations of
//! a new project registered on that folder. The archives are only read: the
//! one thing written in the folder is a write probe that is removed at once
//! (and, when projects keep their own database, that database, made after the
//! conversations are saved). The project and all its conversations are saved
//! in one transaction, so a recovery that fails leaves nothing behind.
//!
//! Kept from the WebView: what is scanned, the limits, which archives count
//! as damaged, how two archives of one conversation collapse into the longer
//! one, the refusal of a folder that is already a project, the reuse of the
//! manifest's project id while it is free and the write probe. Added here:
//! the preview lists each conversation and each archive left behind with its
//! reason, a conversation that is still in a project here is left behind
//! instead of being copied a second time, and a folder that keeps its own
//! project database is sent to Import, which opens it with everything in it.

use crate::desktop::PROJECT_NAME_LIMIT;
use anyhow::{bail, ensure, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wisp_dto::{
    WorkspaceRecoveryScan, WorkspaceRecoverySession, WorkspaceRecoverySkip,
    WorkspaceRecoverySkipReason as Reason, WorkspaceSessionRecoveryPreview,
    WorkspaceSessionRecoveryResult,
};
use wisp_llm::{Message, Role};
use wisp_store::{RecoveredWorkspaceSession, Store};

pub(crate) const HISTORY_RELATIVE: &str = ".wisp/history";
const MAX_ARCHIVE_FILES: usize = 1_000;
const MAX_ARCHIVE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_TOTAL_ARCHIVE_BYTES: u64 = 200 * 1024 * 1024;
const MAX_RECOVERED_MESSAGES: usize = 100_000;
const TITLE_CHARS: usize = 80;

// The host's refusals, each one fixed sentence so the desktop can say it in
// the language in use.
pub(crate) const INVALID_WORKSPACE: &str =
    "Cannot open the chosen folder. Check that it still exists and is a folder.";
pub(crate) const NO_HISTORY: &str =
    "This folder has no .wisp/history folder of saved conversations.";
pub(crate) const HISTORY_NOT_FOLDER: &str =
    "This folder's .wisp/history is a link or a file, not a folder, so it is not read.";
pub(crate) const TOO_MANY_ARCHIVES: &str =
    "This folder has more than 1,000 conversation archives, more than recovery reads.";
pub(crate) const TOO_MANY_BYTES: &str =
    "This folder's conversation archives are larger than the 200 MiB recovery reads.";
pub(crate) const TOO_MANY_MESSAGES: &str =
    "This folder's conversations hold more than 100,000 messages, more than recovery reads.";
pub(crate) const REGISTERED: &str = "This folder is already registered as a project.";
pub(crate) const HAS_PROJECT_STORAGE: &str =
    "This folder keeps its own project database. Open it with Import instead, which brings all of it.";
pub(crate) const IN_DATA: &str = "Keep project files separate from the host data directory";
pub(crate) const NOT_WRITABLE: &str =
    "This folder cannot be written to, so it cannot become a project.";
pub(crate) const NAME_REQUIRED: &str = "Give the project a name";
pub(crate) const NOTHING_TO_RECOVER: &str = "No conversation in this folder can be recovered.";
pub(crate) const SAVE_FAILED: &str =
    "The recovered conversations could not be saved. Nothing was added, and the archives were not changed.";

#[derive(Deserialize)]
struct ContextArchive {
    schema_version: u32,
    frame_id: String,
    message_head: i64,
    messages: Vec<Message>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum HistoryArchive {
    Versioned(ContextArchive),
    MessageArray(Vec<Message>),
}

struct Candidate {
    /// The conversation's frame where the archive names one (an exploration
    /// checkpoint); a hash of its messages otherwise.
    source_frame_id: String,
    /// Whether `source_frame_id` is a frame id that may still be here.
    names_frame: bool,
    source_path: String,
    message_head: i64,
    messages: Vec<Message>,
    created_at: i64,
    updated_at: i64,
}

/// What a scan of one workspace found; the preview and the recovery both
/// start from a fresh one.
pub(crate) struct Scan {
    root: PathBuf,
    summary: WorkspaceSessionRecoveryPreview,
    manifest_project_id: Option<String>,
    sessions: Vec<Candidate>,
    skipped: Vec<WorkspaceRecoverySkip>,
}

fn manifest_string(root: &Path, key: &str) -> Option<String> {
    let bytes = std::fs::read(root.join(".wisp/project.toml")).ok()?;
    if bytes.len() > 64 * 1024 {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    text.lines().find_map(|line| {
        let (candidate, value) = line.split_once('=')?;
        if candidate.trim() != key {
            return None;
        }
        serde_json::from_str::<String>(value.trim())
            .ok()
            .filter(|value| !value.trim().is_empty())
    })
}

fn workspace_name(root: &Path) -> String {
    manifest_string(root, "name")
        .or_else(|| {
            root.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Recovered project".into())
}

fn message_times(messages: &[Message], fallback: i64) -> (i64, i64) {
    let stamps = || {
        messages
            .iter()
            .map(|message| message.ts)
            .filter(|ts| *ts > 0)
    };
    let earliest = stamps().min().unwrap_or(fallback);
    let latest = stamps().max().unwrap_or(earliest);
    (earliest, latest)
}

fn modified_at(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or_else(|| chrono::Utc::now().timestamp())
}

/// The start of the first user message, on one line.
fn title(messages: &[Message]) -> String {
    let text = messages
        .iter()
        .find(|message| message.role == Role::User)
        .map(|message| message.content.as_text())
        .unwrap_or_default();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > TITLE_CHARS {
        let cut: String = line.chars().take(TITLE_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        line
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn skip(source_path: String, reason: Reason, detail: Option<String>) -> WorkspaceRecoverySkip {
    WorkspaceRecoverySkip {
        source_path,
        reason,
        detail,
    }
}

/// Reads `.wisp/history` under `root`; nothing is written. Blocking.
pub(crate) fn scan_workspace(root: &Path) -> Result<Scan> {
    let Ok(root) = dunce::canonicalize(root) else {
        bail!(INVALID_WORKSPACE);
    };
    ensure!(root.is_dir(), INVALID_WORKSPACE);
    let history = root.join(HISTORY_RELATIVE);
    let Ok(history_metadata) = std::fs::symlink_metadata(&history) else {
        bail!(NO_HISTORY);
    };
    ensure!(
        !history_metadata.file_type().is_symlink() && history_metadata.is_dir(),
        HISTORY_NOT_FOLDER
    );
    let Ok(entries) = std::fs::read_dir(&history) else {
        bail!(NO_HISTORY);
    };
    let mut paths = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("json"))
        .collect::<Vec<_>>();
    paths.sort();
    ensure!(paths.len() <= MAX_ARCHIVE_FILES, TOO_MANY_ARCHIVES);

    let archive_count = paths.len();
    let mut valid_archive_count = 0usize;
    let mut invalid_archive_count = 0usize;
    let mut duplicate_archive_count = 0usize;
    let mut total_bytes = 0u64;
    let mut candidates = BTreeMap::<String, Candidate>::new();
    let mut skipped = Vec::new();

    for path in paths {
        let source_path = relative(&root, &path);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata)
                if metadata.is_file()
                    && !metadata.file_type().is_symlink()
                    && metadata.len() > 0
                    && metadata.len() <= MAX_ARCHIVE_BYTES =>
            {
                metadata
            }
            _ => {
                invalid_archive_count += 1;
                skipped.push(skip(source_path, Reason::Unreadable, None));
                continue;
            }
        };
        total_bytes = total_bytes.saturating_add(metadata.len());
        ensure!(total_bytes <= MAX_TOTAL_ARCHIVE_BYTES, TOO_MANY_BYTES);
        let archive = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<HistoryArchive>(&bytes).ok());
        let Some(archive) = archive else {
            invalid_archive_count += 1;
            skipped.push(skip(source_path, Reason::Damaged, None));
            continue;
        };
        let (dedupe_key, source_frame_id, names_frame, message_head, messages) = match archive {
            HistoryArchive::Versioned(archive) if archive.schema_version != 1 => {
                invalid_archive_count += 1;
                skipped.push(skip(source_path, Reason::UnsupportedVersion, None));
                continue;
            }
            HistoryArchive::Versioned(archive)
                if archive.message_head > 0
                    && !archive.frame_id.trim().is_empty()
                    && archive.frame_id.len() <= 256 =>
            {
                (
                    format!("frame:{}", archive.frame_id),
                    archive.frame_id,
                    true,
                    archive.message_head,
                    archive.messages,
                )
            }
            HistoryArchive::Versioned(_) => {
                invalid_archive_count += 1;
                skipped.push(skip(source_path, Reason::Damaged, None));
                continue;
            }
            HistoryArchive::MessageArray(messages) => {
                let Ok(encoded) = serde_json::to_vec(&messages) else {
                    invalid_archive_count += 1;
                    skipped.push(skip(source_path, Reason::Damaged, None));
                    continue;
                };
                let digest = hex::encode(Sha256::digest(encoded));
                (
                    format!("messages:{digest}"),
                    format!("message-sha256:{digest}"),
                    false,
                    i64::try_from(messages.len()).unwrap_or(i64::MAX),
                    messages,
                )
            }
        };
        if !messages.iter().any(|message| message.role == Role::User) {
            invalid_archive_count += 1;
            skipped.push(skip(source_path, Reason::NoUserMessage, None));
            continue;
        }
        valid_archive_count += 1;
        let (created_at, updated_at) = message_times(&messages, modified_at(&metadata));
        let candidate = Candidate {
            source_frame_id,
            names_frame,
            source_path,
            message_head,
            messages,
            created_at,
            updated_at,
        };
        match candidates.entry(dedupe_key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(candidate);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                duplicate_archive_count += 1;
                let current = entry.get();
                // The longer of the two is kept; the other is left behind,
                // naming the one that came instead.
                let left = if (candidate.message_head, candidate.messages.len())
                    > (current.message_head, current.messages.len())
                {
                    entry.insert(candidate)
                } else {
                    candidate
                };
                let kept = entry.get().source_path.clone();
                skipped.push(skip(left.source_path, Reason::Duplicate, Some(kept)));
            }
        }
    }

    let sessions = candidates.into_values().collect::<Vec<_>>();
    let message_count = sessions.iter().map(|s| s.messages.len()).sum::<usize>();
    ensure!(message_count <= MAX_RECOVERED_MESSAGES, TOO_MANY_MESSAGES);
    let summary = WorkspaceSessionRecoveryPreview {
        workspace_dir: root.to_string_lossy().into_owned(),
        suggested_name: workspace_name(&root),
        archive_count,
        valid_archive_count,
        recoverable_session_count: sessions.len(),
        message_count,
        invalid_archive_count,
        duplicate_archive_count,
        earliest_message_at: sessions.iter().map(|s| s.created_at).min(),
        latest_message_at: sessions.iter().map(|s| s.updated_at).max(),
    };
    skipped.sort_by(|a, b| a.source_path.cmp(&b.source_path));
    Ok(Scan {
        manifest_project_id: manifest_string(&root, "project_id"),
        root,
        summary,
        sessions,
        skipped,
    })
}

/// Whether two spellings name one folder: equal, or equal once resolved
/// (ignoring case on Windows, whose file system does).
pub(crate) fn same_workspace_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (dunce::canonicalize(left), dunce::canonicalize(right)) {
        (Ok(left), Ok(right)) => {
            if cfg!(windows) {
                left.to_string_lossy()
                    .eq_ignore_ascii_case(&right.to_string_lossy())
            } else {
                left == right
            }
        }
        _ => false,
    }
}

/// Refuses a folder this host must not register: one that is a project
/// already, one that keeps its own project database (Import opens it, with
/// everything in it) and one inside, or holding, the host's data.
async fn ensure_recoverable_folder(store: &Store, data: &Path, root: &Path) -> Result<()> {
    ensure!(!data.starts_with(root) && !root.starts_with(data), IN_DATA);
    let registered = store
        .list_projects()
        .await?
        .iter()
        .any(|project| same_workspace_path(root, Path::new(project.2.as_str())));
    ensure!(!registered, REGISTERED);
    ensure!(
        !root.join(wisp_store::PROJECT_DATABASE).exists()
            && !root.join(wisp_store::PROJECT_METADATA).exists(),
        HAS_PROJECT_STORAGE
    );
    Ok(())
}

/// Leaves behind each conversation whose frame is still live in a project
/// here, naming the project, so a recovery never copies it a second time.
async fn drop_present(store: &Store, scan: &mut Scan) -> Result<()> {
    let mut kept = Vec::with_capacity(scan.sessions.len());
    for session in std::mem::take(&mut scan.sessions) {
        let project = if session.names_frame {
            store
                .live_frame_project_id(&session.source_frame_id)
                .await?
        } else {
            None
        };
        match project {
            Some(project) => {
                let name = store
                    .get_project_meta(&project)
                    .await?
                    .map(|(name, ..)| name)
                    .unwrap_or(project);
                scan.skipped.push(skip(
                    session.source_path,
                    Reason::AlreadyPresent,
                    Some(name),
                ));
            }
            None => kept.push(session),
        }
    }
    scan.sessions = kept;
    scan.skipped
        .sort_by(|a, b| a.source_path.cmp(&b.source_path));
    let summary = &mut scan.summary;
    summary.recoverable_session_count = scan.sessions.len();
    summary.message_count = scan.sessions.iter().map(|s| s.messages.len()).sum();
    summary.earliest_message_at = scan.sessions.iter().map(|s| s.created_at).min();
    summary.latest_message_at = scan.sessions.iter().map(|s| s.updated_at).max();
    Ok(())
}

async fn scan_for(store: &Store, data: &Path, folder: &Path) -> Result<Scan> {
    let folder = folder.to_path_buf();
    let mut scan = tokio::task::spawn_blocking(move || scan_workspace(&folder)).await??;
    ensure_recoverable_folder(store, data, &scan.root).await?;
    drop_present(store, &mut scan).await?;
    Ok(scan)
}

fn probe_workspace_writable(root: &Path) -> Result<()> {
    let marker = root.join(format!(
        ".wisp-recovery-write-test-{}",
        uuid::Uuid::new_v4()
    ));
    let Ok(file) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    else {
        bail!(NOT_WRITABLE);
    };
    // Closed before it is removed, which Windows requires.
    drop(file);
    ensure!(std::fs::remove_file(&marker).is_ok(), NOT_WRITABLE);
    Ok(())
}

/// What recovering `folder` would bring back and leave behind. Only reads.
pub(crate) async fn preview(
    store: &Store,
    data: &Path,
    folder: &Path,
) -> Result<WorkspaceRecoveryScan> {
    let scan = scan_for(store, data, folder).await?;
    Ok(WorkspaceRecoveryScan {
        sessions: scan
            .sessions
            .iter()
            .map(|session| WorkspaceRecoverySession {
                source_path: session.source_path.clone(),
                title: title(&session.messages),
                message_count: session.messages.len(),
                created_at: session.created_at,
                updated_at: session.updated_at,
            })
            .collect(),
        summary: scan.summary,
        skipped: scan.skipped,
    })
}

/// Validates a recovered project's name as a new project's is.
fn project_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(!name.is_empty(), NAME_REQUIRED);
    ensure!(
        name.chars().count() <= PROJECT_NAME_LIMIT && !name.chars().any(char::is_control),
        "A project name is one line of at most {PROJECT_NAME_LIMIT} characters"
    );
    Ok(name)
}

/// Scans `folder` again, registers it as a project named `name` and saves its
/// recoverable conversations into it, all in one transaction.
pub(crate) async fn recover(
    store: &Store,
    data: &Path,
    folder: &Path,
    name: &str,
    model_id: &str,
) -> Result<WorkspaceSessionRecoveryResult> {
    let name = project_name(name)?;
    let scan = scan_for(store, data, folder).await?;
    ensure!(!scan.sessions.is_empty(), NOTHING_TO_RECOVER);
    let root = scan.root.clone();
    tokio::task::spawn_blocking(move || probe_workspace_writable(&root)).await??;
    persist(store, scan, name, model_id).await
}

async fn persist(
    store: &Store,
    scan: Scan,
    name: &str,
    model_id: &str,
) -> Result<WorkspaceSessionRecoveryResult> {
    // The manifest's id is kept while no project here has it.
    let project_id = match scan.manifest_project_id {
        Some(id) if store.get_project(&id).await?.is_none() => id,
        _ => uuid::Uuid::new_v4().to_string(),
    };
    let recovered = scan
        .sessions
        .into_iter()
        .map(|session| RecoveredWorkspaceSession {
            source_session_id: format!(
                "workspace-history:{project_id}:{}",
                session.source_frame_id
            ),
            source_path: session.source_path,
            messages: session.messages,
            created_at: session.created_at,
            updated_at: session.updated_at,
        })
        .collect::<Vec<_>>();
    let saved = store
        .create_recovered_workspace_project(
            &project_id,
            name,
            &scan.summary.workspace_dir,
            model_id,
            &recovered,
        )
        .await;
    if let Err(error) = saved {
        // Moving a committed project into its own database can fail after
        // the conversations are saved; they are then kept where they are.
        let committed = store.get_project(&project_id).await?.is_some()
            && store.list_sessions(&project_id).await?.len() == recovered.len();
        if !committed {
            tracing::warn!("workspace recovery failed: {error:#}");
            bail!(SAVE_FAILED);
        }
        tracing::warn!("workspace recovery saved, moving to project storage failed: {error:#}");
    }
    Ok(WorkspaceSessionRecoveryResult {
        project_id,
        project_name: name.into(),
        recovered_session_count: recovered.len(),
        message_count: scan.summary.message_count,
        invalid_archive_count: scan.summary.invalid_archive_count,
        duplicate_archive_count: scan.summary.duplicate_archive_count,
    })
}

#[cfg(test)]
#[path = "workspace_recovery_tests.rs"]
mod tests;
