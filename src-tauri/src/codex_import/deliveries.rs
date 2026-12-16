//! Offer completed local Codex work in the project it ran in. Discovery is
//! read-only: no transcript, file contents or model calls cross the WebView
//! boundary. Only a confirmed selection goes through the normal importer.
use super::*;
use crate::session_intake::{
    register_copy, scan_skips, END_SLACK_MS, LARGE_FILE_BYTES, MAX_DIR_FILES, MAX_LISTED,
    START_SLACK_MS,
};
use sha2::{Digest, Sha256};
use std::io::{Seek, SeekFrom};
use std::sync::{LazyLock, Mutex};
use wisp_dto::{
    ExternalOutputSyncFailure, ExternalOutputSyncSummary, ProjectDelivery, ProjectDeliveryFile,
    ProjectDeliveryImport,
};

const CODEX: ImportProvider = ImportProvider::Codex;
const CHANGED: &str = "project_delivery_changed";

#[derive(Clone)]
struct Report {
    id: String,
    started: i64,
    ended: i64,
    title: String,
    digest: String,
    links: Vec<(i64, PathBuf)>,
    completed_turns: Vec<(i64, i64)>,
    truncated: bool,
}

impl Report {
    fn has_new_work(&self, since: Option<i64>) -> bool {
        let cutoff = since.unwrap_or_default();
        self.links.iter().any(|(at, _)| *at > cutoff)
            || self
                .completed_turns
                .iter()
                .any(|(start, _)| *start > cutoff)
    }
}

/// Only inspect a bounded header until the working directory matches. Never
/// resolve an arbitrary cwd from a different project's log on the filesystem.
fn header(path: &Path) -> Option<(String, PathBuf, i64)> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file)
        .take(CODEX_TITLE_SEARCH_BYTES)
        .read_line(&mut line)
        .ok()?;
    let value: serde_json::Value = serde_json::from_str(&line).ok()?;
    let meta = &value["payload"];
    let started = timestamp_ms(value.get("timestamp"));
    if value["type"] != "session_meta" || meta["source"].is_object() || started <= 0 {
        return None;
    }
    let id = meta["id"].as_str()?.trim();
    let cwd = PathBuf::from(meta["cwd"].as_str()?);
    (!id.is_empty() && cwd.is_absolute()).then(|| (id.to_owned(), cwd, started))
}

fn same_root(cwd: &Path, project: &Path) -> bool {
    #[cfg(windows)]
    {
        let normalize = |path: &Path| {
            dunce::simplified(path)
                .components()
                .collect::<PathBuf>()
                .to_string_lossy()
                .to_ascii_lowercase()
        };
        normalize(cwd) == normalize(project)
    }
    #[cfg(not(windows))]
    {
        cwd == project
    }
}

/// A question after the analysis often has no links. Keep the deliverables
/// of every completed turn, never user prompts, code blocks or tool output.
fn report(jsonl: &str, id: &str, cwd: &Path, started: i64) -> Option<Report> {
    let mut ended = 0;
    let mut title = None;
    let mut links = Vec::new();
    let mut assistant_at = 0;
    let mut pending = Vec::new();
    let mut truncated = false;
    let mut turn_id = None;
    let mut turn_start = None;
    let mut completed_turns = Vec::new();
    let mut has_header = false;
    let destinations = |at, text: &str| {
        crate::resource_refs::markdown_paths(text)
            .filter(|p| p.as_os_str().len() <= 4096)
            .take(MAX_LISTED + 1)
            .map(move |path| (at, path))
    };
    for line in jsonl.lines().filter(|line| !line.trim().is_empty()) {
        let record: serde_json::Value = serde_json::from_str(line).ok()?;
        let p = &record["payload"];
        let at = timestamp_ms(record.get("timestamp"));
        match (record["type"].as_str()?, p["type"].as_str()) {
            ("session_meta", _) => {
                if has_header
                    || p["id"].as_str() != Some(id)
                    || Path::new(p["cwd"].as_str()?) != cwd
                    || at != started
                    || p["source"].is_object()
                {
                    return None;
                }
                has_header = true;
            }
            ("event_msg", Some("task_started" | "turn_aborted")) => {
                ended = 0;
                assistant_at = 0;
                pending.clear();
                turn_id = p["turn_id"].as_str().map(str::to_owned);
                turn_start = (p["type"] == "task_started").then_some(at);
            }
            ("response_item", Some("message")) if p["role"] == "user" => {
                ended = 0;
                if title.is_none() {
                    title = codex_title_text(&content_text(&p["content"]));
                }
            }
            ("response_item", Some("message")) if p["role"] == "assistant" => {
                ended = 0;
                assistant_at = at;
                if p["phase"] == "final_answer" {
                    pending.extend(destinations(at, &content_text(&p["content"])));
                }
            }
            ("event_msg", Some("task_complete")) => {
                if turn_id.is_some() && p["turn_id"].as_str() != turn_id.as_deref() {
                    return None;
                }
                if pending.is_empty() && assistant_at > 0 {
                    if let Some(answer) = p["last_agent_message"].as_str() {
                        pending.extend(destinations(assistant_at, answer));
                    }
                }
                links.append(&mut pending);
                if links.len() > MAX_LISTED {
                    links.drain(..links.len() - MAX_LISTED);
                    truncated = true;
                }
                ended = at;
                if let Some(start) = turn_start.take().filter(|start| *start > 0 && *start <= at) {
                    completed_turns.push((start, at));
                }
                turn_id = None;
            }
            _ => {}
        }
    }
    (has_header && ended >= started && !links.is_empty()).then(|| Report {
        id: id.into(),
        started,
        ended,
        links,
        completed_turns,
        title: title.unwrap_or_else(|| "Codex".into()),
        truncated,
        digest: wisp_sync::sha256_hex(jsonl.as_bytes()),
    })
}

// A focus change should not reparse hundreds of unrelated sessions or
// multi-megabyte tool results. Cache only headers and extracted references,
// in memory, for the current discovery window. Confirmation bypasses this.
struct Cached {
    stamp: FileStamp,
    meta: Option<(String, PathBuf, i64)>,
    report: Option<Option<Report>>,
}

fn scan(sessions: &Path, project: &Path) -> Vec<(String, Report)> {
    static CACHE: LazyLock<Mutex<HashMap<String, Cached>>> = LazyLock::new(Default::default);
    let stamps = local_file_stamps(CODEX, sessions);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let live = stamps
        .iter()
        .map(|s| s.path.as_str())
        .collect::<HashSet<_>>();
    cache.retain(|path, _| live.contains(path.as_str()));
    let physical = dunce::canonicalize(project).ok();
    let mut found = Vec::new();
    for stamp in stamps {
        if stamp.size <= 0 || stamp.size > LOCAL_CODEX_MAX_BYTES as i64 {
            continue;
        }
        let path = stamp.path.clone();
        let entry = cache.entry(path.clone()).or_insert_with(|| Cached {
            stamp: stamp.clone(),
            meta: None,
            report: None,
        });
        if entry.stamp != stamp || entry.meta.is_none() {
            entry.stamp = stamp;
            entry.report = None;
            entry.meta = checked_local_session_path_in(CODEX, sessions, &path)
                .ok()
                .and_then(|path| header(&path));
        }
        let Some((id, cwd, start)) = &entry.meta else {
            continue;
        };
        if !same_root(cwd, project) && !physical.as_ref().is_some_and(|p| same_root(cwd, p)) {
            continue;
        }
        if let Some(report) = entry.report.get_or_insert_with(|| {
            let jsonl = read_local_transcript(CODEX, Path::new(&path)).ok()?;
            report(&jsonl, id, cwd, *start)
        }) {
            found.push((path, report.clone()));
        }
    }
    if !found.is_empty() {
        apply_thread_names(sessions, &mut found);
    }
    found.sort_by_key(|(_, report)| std::cmp::Reverse(report.ended));
    found
}

/// Desktop stores the human-readable thread name separately. A missing or
/// partial index is harmless: the first real user turn is the fallback.
fn apply_thread_names(sessions: &Path, found: &mut [(String, Report)]) {
    let Some(parent) = sessions.parent() else {
        return;
    };
    let Ok(mut file) = std::fs::File::open(parent.join("session_index.jsonl")) else {
        return;
    };
    let Ok(meta) = file.metadata() else { return };
    let budget = 1024 * 1024;
    if file
        .seek(SeekFrom::Start(meta.len().saturating_sub(budget)))
        .is_err()
    {
        return;
    }
    for line in BufReader::new(file.take(budget))
        .lines()
        .map_while(Result::ok)
    {
        let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let (Some(id), Some(title)) = (row["id"].as_str(), row["thread_name"].as_str()) else {
            continue;
        };
        if let Some((_, report)) = found.iter_mut().find(|(_, report)| report.id == id) {
            report.title = title.chars().take(120).collect();
        }
    }
}

/// Resolve only non-hidden paths below this project. Check each component
/// before reading a linked folder, including Windows directory junctions.
fn project_path(root: &Path, physical: &Path, path: &Path) -> Option<PathBuf> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root)
            .or_else(|_| path.strip_prefix(physical))
            .ok()?
    } else {
        path
    };
    let mut target = physical.to_path_buf();
    for component in relative.components() {
        let part = match component {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(part) => part,
            _ => return None,
        };
        if scan_skips(part.to_str()?) || part.to_str()?.contains([':', '\\']) {
            return None;
        }
        target.push(part);
        let meta = target.symlink_metadata().ok()?;
        if meta.is_symlink() {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
    }
    let real = dunce::canonicalize(target).ok()?;
    (real != physical && real.starts_with(physical)).then_some(real)
}

fn listing(
    root: &Path,
    source: &str,
    report: &Report,
    since: Option<i64>,
) -> Option<ProjectDelivery> {
    if !report.has_new_work(since) {
        return None;
    }
    let physical = dunce::canonicalize(root).ok()?;
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut hash = Sha256::new();
    hash.update(report.digest.as_bytes());
    hash.update(since.unwrap_or_default().to_le_bytes());
    let mut truncated = report.truncated;
    let mut folders = Vec::new();
    let mut paths = Vec::new();
    let mut relinked = HashSet::new();
    for (at, link) in &report.links {
        let Some(path) = project_path(root, &physical, link) else {
            continue;
        };
        if since.is_some_and(|cutoff| *at > cutoff) {
            relinked.insert(path.clone());
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        if path.is_dir() {
            folders.push(path);
        } else {
            paths.push(path);
        }
    }
    // Prefer explicit links. A folder link includes just its immediate
    // outputs, never an unbounded recursive walk of a research dataset.
    folders.sort_by_key(|path| !relinked.contains(path));
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        let mut children = Vec::new();
        for (index, entry) in entries.flatten().enumerate() {
            if index == MAX_DIR_FILES {
                truncated = true;
                break;
            }
            let Some(child) = project_path(root, &physical, &entry.path()) else {
                continue;
            };
            if child.is_file() && seen.insert(child.clone()) {
                children.push(child)
            }
        }
        children.sort();
        paths.extend(children);
        if paths.len() > MAX_LISTED {
            truncated = true;
            paths.truncate(MAX_LISTED);
            break;
        }
    }
    for path in paths {
        let Ok(meta) = path.metadata() else { continue };
        let modified = modified_at_ms(&meta);
        if !meta.is_file()
            || modified < report.started - START_SLACK_MS
            || modified > report.ended + END_SLACK_MS
        {
            continue;
        }
        if let Some(cutoff) = since {
            // "Updated it" need not repeat the original link. For previous
            // deliverables require a write inside a later completed turn,
            // excluding unrelated edits between turns and aborted turns.
            let linked =
                relinked.contains(&path) || path.parent().is_some_and(|p| relinked.contains(p));
            if modified <= cutoff
                || (!linked
                    && !report
                        .completed_turns
                        .iter()
                        .any(|&(start, end)| start > cutoff && (start..=end).contains(&modified)))
            {
                continue;
            }
        }
        let relative = path
            .strip_prefix(&physical)
            .ok()?
            .to_str()?
            .replace('\\', "/");
        hash.update(relative.as_bytes());
        hash.update([0]);
        hash.update(meta.len().to_le_bytes());
        hash.update(modified.to_le_bytes());
        files.push(ProjectDeliveryFile {
            path: relative,
            size_bytes: meta.len(),
            large: meta.len() > LARGE_FILE_BYTES as u64,
        });
    }
    (!files.is_empty()).then(|| ProjectDelivery {
        source_path: source.into(),
        revision: hex::encode(hash.finalize()),
        title: report.title.clone(),
        update: since.is_some(),
        files,
        truncated,
    })
}

fn previous_end(
    imports: &HashMap<String, (String, Option<i64>)>,
    project: &str,
    id: &str,
) -> Option<i64> {
    // Older imports lack a reliable cutoff. Leave them to the manual importer.
    project_import(imports, project, id).map(|(_, end)| end.unwrap_or(i64::MAX))
}

#[tauri::command]
pub(crate) async fn discover_project_deliveries(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    project_id: String,
) -> Result<Vec<ProjectDelivery>, String> {
    let project = state.require_active(window.label())?;
    if project.id != project_id || project.id == wisp_dto::ASSISTANT_PROJECT_ID {
        return Ok(vec![]);
    }
    let Some(sessions) = CODEX.root().filter(|root| root.is_dir()) else {
        return Ok(vec![]);
    };
    let root = project.root.clone();
    let reports = tokio::task::spawn_blocking(move || scan(&sessions, &root))
        .await
        .map_err(|e| e.to_string())?;
    if reports.is_empty() {
        return Ok(vec![]);
    }
    let imports = state
        .store
        .codex_import_checkpoints(&project.id)
        .await
        .map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        reports
            .into_iter()
            .filter_map(|(path, report)| {
                let since = previous_end(&imports, &project.id, &report.id);
                listing(&project.root, &path, &report, since)
            })
            .take(10)
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

fn check_selection(
    delivery: &ProjectDelivery,
    revision: &str,
    paths: &[String],
) -> Result<(), String> {
    if revision != delivery.revision
        || paths.is_empty()
        || paths.len() > delivery.files.len()
        || paths
            .iter()
            .any(|p| !delivery.files.iter().any(|f| &f.path == p))
    {
        return Err(CHANGED.into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn import_project_delivery(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    project_id: String,
    source_path: String,
    revision: String,
    paths: Vec<String>,
) -> Result<ProjectDeliveryImport, String> {
    let project = state.require_active(window.label())?;
    if project.id != project_id || project.id == wisp_dto::ASSISTANT_PROJECT_ID {
        return Err(CHANGED.into());
    }
    let _activity = state.begin_project_activity(&project.id)?;
    let root = project.root.clone();
    let source = source_path.clone();
    let (id, jsonl, current) = tokio::task::spawn_blocking(move || {
        let path = checked_local_session_path(CODEX, &source).ok()?;
        let (id, cwd, started) = header(&path)?;
        if !same_root(&cwd, &root) && !same_root(&cwd, &dunce::canonicalize(root).ok()?) {
            return None;
        }
        let jsonl = read_local_transcript(CODEX, &path).ok()?;
        let current = report(&jsonl, &id, &cwd, started)?;
        Some((id, jsonl, current))
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or(CHANGED)?;
    let imports = state
        .store
        .codex_import_checkpoints(&project.id)
        .await
        .map_err(|e| e.to_string())?;
    let since = previous_end(&imports, &project.id, &id);
    let root = project.root.clone();
    let source = source_path.clone();
    let delivery = tokio::task::spawn_blocking(move || listing(&root, &source, &current, since))
        .await
        .map_err(|e| e.to_string())?
        .ok_or(CHANGED)?;
    check_selection(&delivery, &revision, &paths)?;
    let model = crate::models::active_profile_id(&state.store).await;
    let result = import_jsonl_locked(
        &state,
        CODEX,
        &project.id,
        &model,
        &source_path,
        &id,
        &jsonl,
    )
    .await?;
    if result.outcome == "diverged" {
        return Err("project_delivery_diverged".into());
    }
    if result.outcome == "skipped" {
        return Err(CHANGED.into());
    }
    let _ = state
        .store
        .mark_external_session_cache_synced(
            "local",
            CODEX.cache_name(),
            &source_path,
            result.message_count,
            result.last_active_at_ms,
        )
        .await;
    let mut outputs = ExternalOutputSyncSummary::default();
    for file in delivery
        .files
        .into_iter()
        .filter(|file| paths.contains(&file.path))
    {
        match register_copy(
            &state.store,
            &project.id,
            &project.root,
            &result.frame_id,
            &file.path,
        )
        .await
        {
            Ok(()) => outputs.synced.push(file.path),
            Err(error) => outputs.failed.push(ExternalOutputSyncFailure {
                path: file.path,
                error,
            }),
        }
    }
    Ok(ProjectDeliveryImport {
        session_id: result.frame_id,
        outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::io::Write;
    use std::time::{Duration, UNIX_EPOCH};

    const BASE: i64 = 1_780_000_000;

    fn event(at: i64, kind: &str, payload: serde_json::Value) -> String {
        let timestamp = chrono::DateTime::from_timestamp(BASE + at, 0)
            .unwrap()
            .to_rfc3339();
        format!(
            "{}\n",
            json!({"timestamp":timestamp, "type":kind, "payload":payload})
        )
    }

    fn meta(root: &Path) -> String {
        event(
            0,
            "session_meta",
            json!({"id":"thread", "cwd": root, "source":"vscode"}),
        )
    }

    fn turn(at: i64, answer: &str) -> String {
        event(
            at,
            "event_msg",
            json!({"type":"task_started", "turn_id":at.to_string()}),
        ) + &event(
            at,
            "response_item",
            json!({"type":"message", "role":"user",
                "content":"Analyze the sample [input](raw.csv)"}),
        ) + &event(
            at + 1,
            "response_item",
            json!({"type":"message", "role":"assistant",
                "phase":"commentary","content":"[draft](draft.txt)"}),
        ) + &event(
            at + 5,
            "response_item",
            json!({"type":"message", "role":"assistant",
                "phase":"final_answer","content":[{"type":"output_text","text":answer}]}),
        ) + &event(
            at + 6,
            "event_msg",
            json!({"type":"task_complete","turn_id":at.to_string(),
                "last_agent_message":answer}),
        )
    }

    fn file(root: &Path, name: &str, at: i64, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = fs::File::create(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs((BASE + at) as u64))
            .unwrap();
    }

    #[test]
    fn only_completed_project_deliverables_are_offered_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("空间转录组");
        let sessions = dir.path().join("sessions");
        let absolute = root
            .join("results/report.md")
            .to_string_lossy()
            .replace('\\', "/");
        for name in [
            "results/report.md",
            "raw.csv",
            "draft.txt",
            "other.csv",
            "models/a.rds",
            "models/nested/child.rds",
            ".wisp/log",
            "models/.private",
            "target/cache",
            "图 1.png",
        ] {
            file(&root, name, 3, "data");
        }
        file(&root, "models/input.rds", -20, "before");
        file(&root, "models/later.rds", 400, "later");
        file(dir.path(), "escape.csv", 3, "outside");
        file(
            dir.path(),
            "session_index.jsonl",
            0,
            r#"{"id":"thread","thread_name":"SAM 结果"}"#,
        );
        let first = meta(&root)
            + &turn(
                1,
                &format!(
                    "[report](<{absolute}>) [again](results/report.md) ![plot](图%201.png) \
            [models](models/) [private](.wisp/log) [escape](../escape.csv) [cache](target/cache) \
            [whole project](.) [online](https://example.org) [missing](missing.txt)"
                ),
            );
        let log = first + &turn(30, "A follow-up without any links");
        file(&sessions, "rollout-main.jsonl", 1, &log);
        file(
            &sessions,
            "rollout-sibling.jsonl",
            1,
            &(meta(&root.join("other")) + &turn(2, "[a](raw.csv)")),
        );
        let rows = scan(&sessions, &root);
        assert_eq!(rows.len(), 1);
        let (source, summary) = &rows[0];
        let delivery = listing(&root, source, summary, None).unwrap();
        assert_eq!(delivery.title, "SAM 结果");
        assert_eq!(
            delivery
                .files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            ["results/report.md", "图 1.png", "models/a.rds"]
        );
        assert!(!root.join("imports").exists());
        assert!(!root.join(".wisp/artifacts").exists());
        assert!(check_selection(&delivery, &delivery.revision, &["other.csv".into()]).is_err());
        assert!(
            check_selection(&delivery, &delivery.revision, &["results/report.md".into()]).is_ok()
        );
        file(&root, "results/report.md", 34, "edited");
        let changed = listing(&root, source, summary, None).unwrap();
        assert!(
            check_selection(&changed, &delivery.revision, &["results/report.md".into()]).is_err()
        );

        // Appending on Windows can leave LastWriteTime unchanged while the
        // producer still has the file open. Length is part of the cache key.
        for suffix in [
            event(40, "event_msg", json!({"type":"task_started"})),
            event(42, "event_msg", json!({"type":"turn_aborted"})),
            "{\"type\":".into(),
        ] {
            file(
                &sessions,
                "rollout-main.jsonl",
                1,
                &format!("{log}{suffix}"),
            );
            assert!(scan(&sessions, &root).is_empty());
        }
    }

    #[test]
    fn unlinked_revisions_must_fall_inside_a_new_completed_turn() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = meta(root) + &turn(1, "[report](report.md) [plots](plots/)");
        let since = Some(parse_codex_jsonl(&first).last_active_at_ms);
        let partial = first
            + &event(20, "event_msg", json!({"type":"task_started"}))
            + &event(25, "event_msg", json!({"type":"turn_aborted"}));
        let followup = partial + &turn(30, "Updated the report and the plots.");
        let summary = report(&followup, "thread", root, BASE * 1000).unwrap();
        file(root, "report.md", 12, "edited between turns");
        file(root, "plots/aborted.png", 23, "interrupted");
        file(root, "plots/original.png", 4, "unchanged");
        assert!(listing(root, "source", &summary, since).is_none());
        file(root, "report.md", 32, "revised");
        file(root, "plots/new.png", 34, "new");
        let delivery = listing(root, "source", &summary, since).unwrap();
        assert_eq!(
            delivery
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["report.md", "plots/new.png"]
        );
        let updated = Some(parse_codex_jsonl(&followup).last_active_at_ms);
        assert!(listing(root, "source", &summary, updated).is_none());
        let again = followup + &turn(50, "See [the report](report.md) again.");
        let summary = report(&again, "thread", root, BASE * 1000).unwrap();
        assert!(listing(root, "source", &summary, updated).is_none());
    }

    #[tokio::test]
    async fn completed_followups_append_once_and_keep_file_versions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let store = Store::open(&dir.path().join("test.sqlite")).await.unwrap();
        store
            .create_project("p", "Project", root.to_str().unwrap())
            .await
            .unwrap();
        let log = meta(&root) + &turn(1, "[old](old.csv) [mapping](map.csv)");
        file(&root, "old.csv", 2, "original");
        file(&root, "map.csv", 3, "one");
        let source = "rollout-main.jsonl";
        let first = import_session_jsonl(CODEX, &store, "p", "m", source, &log)
            .await
            .unwrap();
        let frame = first.frame_id;
        let snapshot = store
            .load_messages_since(&frame, None)
            .await
            .unwrap()
            .cursor
            .unwrap();
        let register = || register_copy(&store, "p", &root, &frame, "map.csv");
        register().await.unwrap();
        register().await.unwrap();
        let artifact = wisp_store::logical_artifact_id("p", "path:map.csv");
        assert_eq!(
            store.list_artifact_versions(&artifact).await.unwrap().len(),
            1
        );
        let checkpoint = || async {
            let imports = store.codex_import_checkpoints("p").await.unwrap();
            previous_end(&imports, "p", "thread")
        };
        let since = checkpoint().await;
        assert_eq!(since, Some((BASE + 6) * 1000));
        let question = log + &turn(30, "Only a question");
        let summary = report(&question, "thread", &root, BASE * 1000).unwrap();
        assert!(listing(&root, source, &summary, since).is_none());
        let next = question + &turn(60, "[mapping](map.csv) [new](new.csv)");
        file(&root, "map.csv", 61, "two");
        file(&root, "new.csv", 62, "new");
        let summary = report(&next, "thread", &root, BASE * 1000).unwrap();
        let delivery = listing(&root, source, &summary, since).unwrap();
        assert!(delivery.update);
        assert_eq!(
            delivery
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["map.csv", "new.csv"]
        );
        let updated = import_session_jsonl(CODEX, &store, "p", "m", source, &next)
            .await
            .unwrap();
        assert_eq!(updated.frame_id, frame);
        assert_eq!(updated.outcome, "updated");
        let tail = store
            .load_messages_since(&frame, Some(&snapshot))
            .await
            .unwrap();
        assert!(!tail.reset);
        assert_eq!(tail.messages.len(), 6);
        assert!(store
            .append_imported_messages(&frame, &snapshot, &[Message::user("stale")])
            .await
            .is_err());
        register().await.unwrap();
        let versions = store.list_artifact_versions(&artifact).await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(
            versions[1].parent_version_id.as_ref(),
            Some(&versions[0].id)
        );
        assert_eq!(fs::read_to_string(root.join("map.csv")).unwrap(), "two");
        assert_eq!(
            fs::read_to_string(root.join(&versions[0].storage_path)).unwrap(),
            "one"
        );
        let since = checkpoint().await;
        assert!(listing(&root, source, &summary, since).is_none());
        store
            .append_message(&frame, 10, &Message::user("continued inside Wisp"))
            .await
            .unwrap();
        let more = next + &turn(80, "[new](new.csv)");
        let result = import_session_jsonl(CODEX, &store, "p", "m", source, &more)
            .await
            .unwrap();
        assert_eq!(result.outcome, "diverged");
        assert_eq!(checkpoint().await, since);
        assert_eq!(store.message_count(&frame).await.unwrap(), 10);
        assert_eq!(store.list_sessions("p").await.unwrap().len(), 1);
    }

    #[test]
    fn desktop_media_can_exceed_32_mib_without_losing_calls_or_the_last_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-large.jsonl");
        let mut log = fs::File::create(&path).unwrap();
        log.write_all(meta(dir.path()).as_bytes()).unwrap();
        let image = "a".repeat(1024 * 1024);
        for id in 0..33 {
            let call = event(
                1,
                "response_item",
                json!({"type":"custom_tool_call","call_id":id.to_string(),
                "name":"exec","input":"plot"}),
            );
            let result = event(
                2,
                "response_item",
                json!({"type":"custom_tool_call_output",
                "call_id":id.to_string(), "output":[{"type":"output_text","text":"saved"},
                    {"type":"input_image","image_url":image}]}),
            );
            log.write_all(call.as_bytes()).unwrap();
            log.write_all(result.as_bytes()).unwrap();
        }
        log.write_all(turn(5, "[Table](tables/a.csv)").as_bytes())
            .unwrap();
        drop(log);
        assert!(path.metadata().unwrap().len() > CONTEXT_ROLLOUT_MAX_BYTES);
        let jsonl = read_local_transcript(CODEX, &path).unwrap();
        assert!(jsonl.len() < 50_000);
        let parsed = parse_codex_jsonl(&jsonl);
        assert_eq!(parsed.tool_calls().count(), 33);
        assert_eq!(parsed.messages[1].text, "saved");
        assert_eq!(
            parsed.messages.last().unwrap().text,
            "[Table](tables/a.csv)"
        );
        assert_eq!(
            report(&jsonl, "thread", dir.path(), BASE * 1000)
                .unwrap()
                .links
                .len(),
            1
        );
    }
}
