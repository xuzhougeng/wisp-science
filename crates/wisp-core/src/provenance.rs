//! Best-effort artifact provenance: snapshot the workspace around a producing
//! tool call and diff to learn which files it wrote and read.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use wisp_tools::content::{checksums, FileContent, TOTAL_LIMIT};

const MAX_UNDO_TEXT_BYTES: u64 = 10 * 1024 * 1024;
const MAX_UNDO_CAPTURE_BYTES: u64 = 32 * 1024 * 1024;
/// What the runtime tools accept as one script.
const MAX_SAVED_SCRIPT_BYTES: u64 = 1024 * 1024;

/// Reported to `Output::provenance` after a producing tool writes ≥1 file.
#[derive(Debug, Clone, Default)]
pub struct ProvenanceRecord {
    pub tool: String,
    pub language: String,
    pub source: String,
    pub output: String,
    pub success: bool,
    pub files_written: Vec<String>,
    /// A file among `files_written` as well is one the code read before it
    /// wrote it again.
    pub files_read: Vec<String>,
    /// What those held before the call. One over the limits, or that could not
    /// be told before the call to be rewritten, is missing here.
    pub files_before: Vec<FileContent>,
    pub file_changes: Vec<ProvenanceFileChange>,
    /// The interpreter that ran the code, as it reported itself. `None` for a
    /// command, whose interpreter nobody asked.
    pub environment: Option<wisp_tools::RuntimeEnvironment>,
    /// What the call took from its session's memory, as the session said.
    pub session: Option<wisp_tools::SessionNames>,
}

/// A bounded preimage for undoing one local text-file change.
#[derive(Debug, Clone, Default)]
pub struct ProvenanceFileChange {
    pub path: String,
    pub before_exists: bool,
    pub before_text: Option<String>,
    pub before_checksum: Option<String>,
    pub after_checksum: Option<String>,
    pub reversible: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TextPreimage {
    pub text: String,
    pub checksum: String,
}

/// Directory names omitted by workspace snapshots at any depth.
///
/// Runtime launchers also send this exact policy to local Python workers so
/// paths the host can never attribute do not consume the worker's report cap.
/// Keep the policy here: snapshot traversal and reported-write folding remain
/// the final source of truth.
pub const SNAPSHOT_SKIP_DIRS: &[&str] = &[
    ".git",
    ".venv",
    "node_modules",
    ".wisp",
    "uploads",
    "__pycache__",
];
// ponytail: recursive mtime scan, capped + heavy dirs skipped. Swap for an fs-notify
// watcher only if this shows up in a profile.
const MAX_ENTRIES: usize = 20_000;

/// Where attachments are kept. The agent reads them there but did not make
/// them, so they stay out of the snapshot, which decides what a call wrote and
/// what can be undone, and are only looked at for what it read.
const UPLOADS_DIR: &str = "uploads";
/// Counted apart, so that attachments never use up the entries of the project.
const MAX_UPLOAD_ENTRIES: usize = 5_000;

pub fn is_producing(tool: &str) -> bool {
    matches!(
        tool,
        "python"
            | "r"
            | "shell"
            | "write"
            | "edit"
            | "generate_image"
            | "generate_video"
            | "suggest_docx_edit"
    )
}

pub fn language_of(tool: &str) -> String {
    match tool {
        "python" => "python",
        "r" => "r",
        "shell" => "bash",
        _ => "text",
    }
    .to_string()
}

pub fn source_of(tool: &str, args: &serde_json::Value) -> String {
    let key = match tool {
        "python" | "r" => "code",
        "write" | "edit" | "generate_image" | "generate_video" => "path",
        "suggest_docx_edit" => "output_path",
        _ => "cmd",
    };
    args.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

/// What a producing call runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallSource {
    /// The tool that runs it. Empty when that is not known before the call,
    /// and then nothing is known of the files it will rewrite.
    pub tool: String,
    /// The code or command, or the path a file tool writes.
    pub text: String,
    /// The project file `text` was read from, project-relative, when the call
    /// ran a saved script by its path.
    pub script: Option<String>,
}

impl From<&str> for CallSource {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            ..Self::default()
        }
    }
}

impl CallSource {
    /// A `python`/`r` call that names a saved script runs what the file holds
    /// now, so this is read before the call.
    pub fn of(root: &Path, tool: &str, args: &serde_json::Value) -> Self {
        let text = source_of(tool, args);
        if text.trim().is_empty() && matches!(tool, "python" | "r") {
            let path = args.get("script_path").and_then(|path| path.as_str());
            if let Some(saved) = path.and_then(|path| saved_script(root, path)) {
                return Self {
                    tool: tool.to_owned(),
                    ..saved
                };
            }
        }
        Self {
            tool: tool.to_owned(),
            text,
            script: None,
        }
    }
}

/// A script the runtime tools would run. One they refuse runs nothing, so it
/// needs no source.
fn saved_script(root: &Path, path: &str) -> Option<CallSource> {
    let mut parts = Vec::new();
    for part in Path::new(path.trim()).components() {
        match part {
            std::path::Component::Normal(part) => parts.push(part.to_str()?),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    let script = parts.join("/");
    if script.is_empty() {
        return None;
    }
    let file = wisp_tools::safety::validate_file_path(root, &script).ok()?;
    let metadata = std::fs::metadata(&file).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SAVED_SCRIPT_BYTES {
        return None;
    }
    Some(CallSource {
        text: std::fs::read_to_string(&file).ok()?,
        script: Some(script),
        ..CallSource::default()
    })
}

/// Recursive path→mtime map of the workspace, skipping heavy dirs, capped.
pub fn snapshot(root: &Path) -> BTreeMap<PathBuf, SystemTime> {
    snapshot_capped(root, MAX_ENTRIES)
}

/// The snapshot of the project's own `uploads/` folder.
fn uploads_snapshot(root: &Path) -> BTreeMap<PathBuf, SystemTime> {
    snapshot_capped(&root.join(UPLOADS_DIR), MAX_UPLOAD_ENTRIES)
}

/// The files that are the same in both snapshots, workspace-relative. One that
/// changed in between, whoever wrote it, is not known to be what a call read.
fn unchanged(
    before: &BTreeMap<PathBuf, SystemTime>,
    after: &BTreeMap<PathBuf, SystemTime>,
    root: &Path,
) -> Vec<String> {
    after
        .iter()
        .filter(|(path, modified)| before.get(*path) == Some(*modified))
        .map(|(path, _)| workspace_relative(root, path))
        .collect()
}

/// Parallel conversations of one project run producing tools concurrently
/// against the same workspace root, so the pre/post mtime diff alone would
/// credit every overlapping call with every file another session wrote (#911).
/// Each producing call registers a window here and, on completion, learns
/// which other windows overlapped it. Windows carry an opaque conversation
/// scope: windows of the same scope (one conversation and its subagents) are
/// not foreign to each other, so a parent turn and its parallel subagents do
/// not suppress each other's attribution.
#[derive(Default)]
struct RootWindows {
    next_id: u64,
    /// window id → every producing call still in flight.
    active: HashMap<u64, ActiveWindow>,
    /// Windows that already ended but may still overlap an active window.
    ended: Vec<EndedWindow>,
}

struct ActiveWindow {
    started: SystemTime,
    scope: Option<String>,
}

struct EndedWindow {
    started: SystemTime,
    ended: SystemTime,
    scope: Option<String>,
}

static WINDOWS: OnceLock<Mutex<HashMap<String, RootWindows>>> = OnceLock::new();

fn windows() -> &'static Mutex<HashMap<String, RootWindows>> {
    WINDOWS.get_or_init(Default::default)
}

/// One producing tool call's registration in the per-root window registry.
/// Dropping without `finish` still deregisters, so a cancelled call cannot
/// poison attribution for the rest of the process lifetime.
pub struct ProducingWindow {
    root_key: String,
    id: u64,
    started: SystemTime,
    scope: Option<String>,
    closed: bool,
}

/// A closed producing window: its own span plus the spans of every foreign
/// (different-scope) window that overlapped it.
pub struct FinishedWindow {
    pub started: SystemTime,
    pub ended: SystemTime,
    pub foreign: Vec<(SystemTime, SystemTime)>,
}

/// Register a producing tool call against `root` before its pre-snapshot.
/// `scope` identifies the conversation tree this call belongs to (a root frame
/// id); calls without a scope treat every other window as foreign.
pub fn begin_window(root: &Path, scope: Option<&str>) -> ProducingWindow {
    let root_key = path_identity(root);
    let started = SystemTime::now();
    let scope = scope.map(str::to_owned);
    let mut map = windows()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = map.entry(root_key.clone()).or_default();
    let id = entry.next_id;
    entry.next_id += 1;
    entry.active.insert(
        id,
        ActiveWindow {
            started,
            scope: scope.clone(),
        },
    );
    ProducingWindow {
        root_key,
        id,
        started,
        scope,
        closed: false,
    }
}

impl ProducingWindow {
    /// Close this window after the post-snapshot and return its span together
    /// with the span of every foreign producing window (still active or
    /// already ended) that overlapped it. Still-active windows are clamped to
    /// now, which covers every mtime this call can have observed.
    pub fn finish(mut self) -> FinishedWindow {
        self.close()
    }

    fn is_foreign(&self, other: Option<&str>) -> bool {
        match (self.scope.as_deref(), other) {
            (Some(mine), Some(theirs)) => mine != theirs,
            _ => true,
        }
    }

    fn close(&mut self) -> FinishedWindow {
        let ended_at = SystemTime::now();
        if self.closed {
            return FinishedWindow {
                started: self.started,
                ended: ended_at,
                foreign: Vec::new(),
            };
        }
        self.closed = true;
        let mut map = windows()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = map.get_mut(&self.root_key) else {
            return FinishedWindow {
                started: self.started,
                ended: ended_at,
                foreign: Vec::new(),
            };
        };
        entry.active.remove(&self.id);
        let mut foreign: Vec<(SystemTime, SystemTime)> = entry
            .active
            .values()
            .filter(|window| self.is_foreign(window.scope.as_deref()))
            .map(|window| (window.started, ended_at))
            .collect();
        foreign.extend(
            entry
                .ended
                .iter()
                .filter(|window| {
                    window.ended >= self.started && self.is_foreign(window.scope.as_deref())
                })
                .map(|window| (window.started, window.ended)),
        );
        if entry.active.is_empty() {
            map.remove(&self.root_key);
        } else {
            entry.ended.push(EndedWindow {
                started: self.started,
                ended: ended_at,
                scope: self.scope.clone(),
            });
            let oldest_active = entry
                .active
                .values()
                .map(|window| window.started)
                .min()
                .unwrap_or(ended_at);
            entry.ended.retain(|window| window.ended >= oldest_active);
        }
        FinishedWindow {
            started: self.started,
            ended: ended_at,
            foreign,
        }
    }
}

impl Drop for ProducingWindow {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Widen other windows when checking whether an mtime falls inside them, so
/// coarse filesystem timestamp truncation cannot leak a neighbor's write past
/// the interval check.
const OVERLAP_MTIME_SLACK: Duration = Duration::from_secs(2);

/// Drop written paths whose authorship is ambiguous because a foreign
/// producing tool call overlapped this one. A path is kept only when this
/// call's source names it, or when the file's mtime falls inside this call's
/// own window and outside every foreign one. Requiring the own window rejects
/// backdated timestamps (e.g. tar extraction preserving old mtimes), which
/// would otherwise be credited to an unrelated bystander call (#911).
/// Wrong attribution is worse than missing attribution.
pub fn retain_unambiguous_writes(
    written: &mut Vec<String>,
    after: &BTreeMap<PathBuf, SystemTime>,
    root: &Path,
    source: &str,
    window: &FinishedWindow,
) {
    if window.foreign.is_empty() {
        return;
    }
    let own_start = window
        .started
        .checked_sub(OVERLAP_MTIME_SLACK)
        .unwrap_or(UNIX_EPOCH);
    let own_end = window
        .ended
        .checked_add(OVERLAP_MTIME_SLACK)
        .unwrap_or(window.ended);
    written.retain(|relative| {
        let path = root.join(relative);
        if source_mentions_path(source, root, &path) {
            return true;
        }
        let Some(mtime) = after.get(&path) else {
            return false;
        };
        if *mtime < own_start || *mtime > own_end {
            return false;
        }
        window.foreign.iter().all(|(start, end)| {
            let start = start.checked_sub(OVERLAP_MTIME_SLACK).unwrap_or(UNIX_EPOCH);
            let end = end.checked_add(OVERLAP_MTIME_SLACK).unwrap_or(*end);
            *mtime < start || *mtime > end
        })
    });
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn path_identity(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        path.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn relative_identity(path: &str) -> String {
    path_identity(Path::new(path))
}

/// True when [`snapshot`] would never have reported `relative`, because one
/// of its parent directories is in `SKIP_DIRS`. Applies the snapshot's own
/// rule — a directory is skipped by name at any depth — so the two cannot
/// drift.
fn is_snapshot_skipped(relative: &str) -> bool {
    match relative.rsplit_once('/') {
        Some((parents, _)) => parents
            .split('/')
            .any(|dir| SNAPSHOT_SKIP_DIRS.contains(&dir)),
        None => false,
    }
}

/// Union interpreter-reported writes into the diff-derived list.
///
/// A report bypasses the workspace snapshot, so it must be confined by the
/// snapshot's exclusions first: otherwise a cell that merely imports a
/// project-local module credits itself with the `__pycache__` bytecode the
/// import wrote, and the record names paths the diff could never produce.
pub fn union_reported_writes(paths: &mut Vec<String>, reported: &[String]) {
    let kept: Vec<String> = reported
        .iter()
        .filter(|path| !is_snapshot_skipped(path))
        .cloned()
        .collect();
    union_paths_by_identity(paths, &kept);
}

/// Union `extra` into `paths`, keeping the spelling already present when
/// two spellings resolve to one file (`out\b.txt` vs `out/b.txt`; case
/// variants on Windows). Every merge of written paths goes through here so
/// the equality rule cannot drift between call sites.
pub fn union_paths_by_identity(paths: &mut Vec<String>, extra: &[String]) {
    if extra.is_empty() {
        return;
    }
    let mut seen: HashSet<String> = paths.iter().map(|p| relative_identity(p)).collect();
    let mut inserted = false;
    for path in extra {
        if seen.insert(relative_identity(path)) {
            paths.push(path.clone());
            inserted = true;
        }
    }
    // Only re-sort when something was added: a report that covers nothing
    // new must leave the record byte-identical to the pre-report behavior.
    if inserted {
        paths.sort();
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    path_identity(left) == path_identity(right)
}

pub fn is_text_path(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "md" | "markdown"
            | "rmd"
            | "qmd"
            | "txt"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "html"
            | "htm"
            | "css"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "rs"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hxx"
            | "cs"
            | "go"
            | "java"
            | "kt"
            | "kts"
            | "swift"
            | "py"
            | "pyi"
            | "r"
            | "rb"
            | "php"
            | "lua"
            | "pl"
            | "pm"
            | "scala"
            | "clj"
            | "cljs"
            | "ex"
            | "exs"
            | "erl"
            | "hrl"
            | "fs"
            | "fsx"
            | "vb"
            | "vue"
            | "svelte"
            | "astro"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ps1"
            | "bat"
            | "cmd"
            | "tex"
            | "bib"
            | "log"
            | "ini"
            | "cfg"
            | "conf"
            | "sql"
            | "ipynb"
    )
}

/// Fold backslashes into forward slashes and collapse runs of slashes, so an
/// escaped Windows separator in program text (`out\\b.txt` → `out//b.txt`)
/// still lines up with the normalized relative path (`out/b.txt`).
pub(crate) fn normalize_path_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_was_slash = false;
    for ch in text.chars() {
        let ch = if ch == '\\' { '/' } else { ch };
        if ch == '/' && previous_was_slash {
            continue;
        }
        previous_was_slash = ch == '/';
        out.push(ch);
    }
    #[cfg(windows)]
    {
        out.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        out
    }
}

fn is_path_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/')
}

/// Whole-token occurrence of a normalized path inside normalized program
/// text. Boundary characters on both sides must not be path characters, so
/// `results.csv` is not "named" by a source that only writes
/// `final_results.csv` (#911). An explicit `./` prefix still counts.
fn mentions_path_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = haystack[from..].find(needle) {
        let start = from + found;
        let end = start + needle.len();
        let prefix = &haystack[..start];
        let before_ok = match prefix.chars().next_back() {
            None => true,
            Some('/') => {
                prefix.ends_with("./")
                    && prefix[..prefix.len() - 2]
                        .chars()
                        .next_back()
                        .is_none_or(|ch| !is_path_char(ch))
            }
            Some(ch) => !is_path_char(ch),
        };
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_path_char(ch));
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

fn source_mentions_path(source: &str, root: &Path, path: &Path) -> bool {
    let source = normalize_path_text(source);
    let absolute = normalize_path_text(&path.to_string_lossy());
    let relative = normalize_path_text(&path.strip_prefix(root).unwrap_or(path).to_string_lossy());
    mentions_path_token(&source, &absolute) || mentions_path_token(&source, &relative)
}

/// Capture only bounded text files explicitly named by a producing tool.
///
/// New files need no preimage. Existing files whose destination is computed
/// dynamically remain visible in the undo preview but are not overwritten.
pub fn capture_text_preimages(
    before: &BTreeMap<PathBuf, SystemTime>,
    root: &Path,
    source: &str,
) -> BTreeMap<PathBuf, TextPreimage> {
    let mut out = BTreeMap::new();
    let mut captured = 0_u64;
    for path in before.keys() {
        if !is_text_path(path) || !source_mentions_path(source, root, path) {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        let len = metadata.len();
        if len > MAX_UNDO_TEXT_BYTES
            || captured
                .checked_add(len)
                .is_none_or(|total| total > MAX_UNDO_CAPTURE_BYTES)
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        captured += len;
        out.insert(
            path.clone(),
            TextPreimage {
                checksum: sha256_hex(text.as_bytes()),
                text,
            },
        );
    }
    out
}

fn read_current_text(path: &Path) -> Result<(String, String), &'static str> {
    let metadata = std::fs::metadata(path).map_err(|_| "file is no longer readable")?;
    if metadata.len() > MAX_UNDO_TEXT_BYTES {
        return Err("text file exceeds the 10 MiB undo limit");
    }
    let bytes = std::fs::read(path).map_err(|_| "file is no longer readable")?;
    let text = String::from_utf8(bytes).map_err(|_| "binary files are not supported yet")?;
    let checksum = sha256_hex(text.as_bytes());
    Ok((text, checksum))
}

/// Turn the provenance diff into bounded undo entries.
pub fn undo_file_changes(
    before: &BTreeMap<PathBuf, SystemTime>,
    root: &Path,
    written: &[String],
    preimages: &BTreeMap<PathBuf, TextPreimage>,
) -> Vec<ProvenanceFileChange> {
    written
        .iter()
        .map(|relative| {
            let requested_path = root.join(relative);
            let before_path = before
                .keys()
                .find(|path| same_path(path, &requested_path))
                .cloned();
            let before_exists = before_path.is_some();
            let path = before_path.as_deref().unwrap_or(&requested_path);
            if !is_text_path(path) {
                return ProvenanceFileChange {
                    path: relative.clone(),
                    before_exists,
                    reason: Some("binary files are not supported yet".into()),
                    ..Default::default()
                };
            }
            let (_, after_checksum) = match read_current_text(path) {
                Ok(current) => current,
                Err(reason) => {
                    return ProvenanceFileChange {
                        path: relative.clone(),
                        before_exists,
                        reason: Some(reason.into()),
                        ..Default::default()
                    };
                }
            };
            if !before_exists {
                return ProvenanceFileChange {
                    path: relative.clone(),
                    before_exists: false,
                    after_checksum: Some(after_checksum),
                    reversible: true,
                    ..Default::default()
                };
            }
            let Some(preimage) = preimages.get(path) else {
                return ProvenanceFileChange {
                    path: relative.clone(),
                    before_exists: true,
                    after_checksum: Some(after_checksum),
                    reason: Some("pre-change text was not captured safely".into()),
                    ..Default::default()
                };
            };
            ProvenanceFileChange {
                path: relative.clone(),
                before_exists: true,
                before_text: Some(preimage.text.clone()),
                before_checksum: Some(preimage.checksum.clone()),
                after_checksum: Some(after_checksum),
                reversible: true,
                reason: None,
            }
        })
        .collect()
}

/// Add writes that an mtime-only workspace scan can miss.
///
/// Explicit file tools name their destination, while captured text preimages
/// let shell/Python/R calls prove a content change without trusting timestamp
/// granularity.
pub fn augment_written_paths(
    tool: &str,
    root: &Path,
    source: &str,
    success: bool,
    preimages: &BTreeMap<PathBuf, TextPreimage>,
    written: &mut Vec<String>,
) {
    let relative = |path: &Path| {
        path.strip_prefix(root)
            .ok()
            .filter(|path| {
                !path.as_os_str().is_empty()
                    && path
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_)))
            })
            .map(|path| path.to_string_lossy().replace('\\', "/"))
    };
    for (path, preimage) in preimages {
        if read_current_text(path).is_ok_and(|(_, checksum)| checksum != preimage.checksum) {
            if let Some(path) = relative(path) {
                written.push(path);
            }
        }
    }
    if success
        && matches!(
            tool,
            "write" | "edit" | "generate_image" | "generate_video" | "suggest_docx_edit"
        )
    {
        let source_path = Path::new(source);
        let path = if source_path.is_absolute() {
            source_path.to_path_buf()
        } else {
            root.join(source_path)
        };
        if path.is_file() && !preimages.keys().any(|before| same_path(before, &path)) {
            if let Some(path) = relative(&path) {
                written.push(path);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    written.retain(|path| seen.insert(path_identity(&root.join(path))));
    written.sort();
}

fn snapshot_capped(root: &Path, max_entries: usize) -> BTreeMap<PathBuf, SystemTime> {
    snapshot_counted(root, max_entries).0
}

/// The snapshot, and whether it holds every file: `false` when the folder has
/// more entries than `max_entries`, and the rest was not looked at.
fn snapshot_counted(root: &Path, max_entries: usize) -> (BTreeMap<PathBuf, SystemTime>, bool) {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0;
    let mut whole = true;
    'walk: while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if visited >= max_entries {
                whole = false;
                break 'walk;
            }
            visited += 1;
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_dir() {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !SNAPSHOT_SKIP_DIRS.contains(&name) {
                    stack.push(p);
                }
            } else if ft.is_file() {
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                out.insert(p, mtime);
            }
        }
    }
    (out, whole)
}

fn workspace_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Diff two snapshots → (files_written, files_read), both workspace-relative.
/// written = new or mtime-advanced files; read = pre-existing files (not also written)
/// whose relative path appears literally in `source`.
pub fn diff(
    before: &BTreeMap<PathBuf, SystemTime>,
    after: &BTreeMap<PathBuf, SystemTime>,
    root: &Path,
    source: &str,
) -> (Vec<String>, Vec<String>) {
    let rel = |path: &Path| workspace_relative(root, path);
    let mut written = Vec::new();
    for (p, mt) in after {
        match before.get(p) {
            None => written.push(rel(p)),
            Some(old) if mt > old => written.push(rel(p)),
            _ => {}
        }
    }
    written.sort();
    let wset: std::collections::HashSet<&String> = written.iter().collect();
    let normalized_source = normalize_path_text(source);
    let mut read = Vec::new();
    for p in before.keys() {
        let r = rel(p);
        if !r.is_empty()
            && !wset.contains(&r)
            && mentions_path_token(&normalized_source, &normalize_path_text(&r))
        {
            read.push(r);
        }
    }
    read.sort();
    (written, read)
}

/// What the files that the call is about to read and write again hold now.
fn contents_to_replace(
    source: &CallSource,
    root: &Path,
    before: &BTreeMap<PathBuf, SystemTime>,
) -> Vec<FileContent> {
    let files: Vec<String> = before
        .keys()
        .map(|path| workspace_relative(root, path))
        .collect();
    let replaced: Vec<String> = crate::script_inputs::opened(
        &source.tool,
        &source.text,
        source.script.as_deref(),
        root,
        files.iter(),
    )
    .into_iter()
    .filter(|file| file.as_before && file.may_write)
    .map(|file| file.path)
    .collect();
    checksums(root, replaced.iter(), TOTAL_LIMIT)
}

/// The workspace state captured before a producing tool call, closed by
/// [`Capture::finish`] once the call returns. Both halves run the directory
/// walk on the blocking pool so the agent loop never stalls on I/O.
pub struct Capture {
    root: PathBuf,
    source: String,
    script: Option<String>,
    window: ProducingWindow,
    before: BTreeMap<PathBuf, SystemTime>,
    uploads: BTreeMap<PathBuf, SystemTime>,
    preimages: BTreeMap<PathBuf, TextPreimage>,
    contents: Vec<FileContent>,
    /// What the interpreter of the call said it opened for reading.
    reported_reads: Vec<String>,
    /// What the snapshots of before the call do not hold, when the project
    /// has more files than they take.
    beyond: Beyond,
    /// How many entries of the project a snapshot takes.
    max_entries: usize,
}

/// What a snapshot taken before a call leaves out because the folder has more
/// entries than it takes. A file that is not in such a snapshot may still
/// have been there.
#[derive(Debug, Clone, Copy)]
struct Beyond {
    /// When the snapshots were taken.
    began: SystemTime,
    project: bool,
    uploads: bool,
}

/// How long before a call a file must have been written last to count as
/// there before it without having been seen: file systems keep times to two
/// seconds at the coarsest, so a later one may belong to the call itself.
const SETTLED_BEFORE: Duration = Duration::from_secs(2);

impl Beyond {
    /// The files among `reported` that a capped snapshot did not get to and
    /// that were last written well before the call, so that the call read
    /// them as they still are. Only asked of the folders whose snapshot was
    /// capped: in a whole snapshot, a file that is missing was not there.
    fn settled(self, root: &Path, reported: &[String], seen: &[String]) -> Vec<String> {
        if !self.project && !self.uploads {
            return Vec::new();
        }
        let seen: HashSet<String> = seen.iter().map(|path| relative_identity(path)).collect();
        let Some(limit) = self.began.checked_sub(SETTLED_BEFORE) else {
            return Vec::new();
        };
        reported
            .iter()
            .filter(|path| !seen.contains(&relative_identity(path)))
            .filter_map(|path| {
                let relative = path.replace('\\', "/");
                let mut names = relative.split('/');
                let file = names.next_back()?;
                let folders: Vec<&str> = names.collect();
                let plain = |name: &&str| !name.is_empty() && *name != "." && *name != "..";
                if !plain(&file) || !folders.iter().all(plain) {
                    return None;
                }
                let capped = match folders.first() {
                    Some(&UPLOADS_DIR) => self.uploads,
                    _ => self.project,
                };
                let skipped = folders
                    .iter()
                    .skip(usize::from(folders.first() == Some(&UPLOADS_DIR)))
                    .any(|name| SNAPSHOT_SKIP_DIRS.contains(name));
                if !capped || skipped {
                    return None;
                }
                let metadata = std::fs::symlink_metadata(root.join(&relative)).ok()?;
                (metadata.is_file() && metadata.modified().ok()? <= limit).then_some(relative)
            })
            .collect()
    }
}

/// The directory names under which an interpreter's report of what it read is
/// not taken: those of [`SNAPSHOT_SKIP_DIRS`] but the attachments, which the
/// code reads without having made them.
pub fn reported_read_skip_dirs() -> Vec<&'static str> {
    SNAPSHOT_SKIP_DIRS
        .iter()
        .copied()
        .filter(|name| *name != UPLOADS_DIR)
        .collect()
}

/// The files among `reported` that the call read as they were before it:
/// those of `unchanged`, the project files and attachments that were there
/// before the call and that it did not change. Anything else a report names
/// is left out: a file the call wrote as well is followed by what its code
/// says, because a report does not tell whether it was read first, and a file
/// the snapshot does not hold is not known to have been there.
fn reads_as_reported(reported: &[String], unchanged: &[String]) -> Vec<String> {
    if reported.is_empty() {
        return Vec::new();
    }
    let known: HashMap<String, &String> = unchanged
        .iter()
        .map(|path| (relative_identity(path), path))
        .collect();
    reported
        .iter()
        // In the spelling the snapshot has.
        .filter_map(|path| {
            known
                .get(&relative_identity(path))
                .map(|path| (*path).clone())
        })
        .collect()
}

impl Capture {
    /// Register the window before the pre-snapshot so concurrent sessions of
    /// the same workspace can tell which of each other's writes are theirs.
    pub async fn begin(root: &Path, scope: Option<&str>, source: impl Into<CallSource>) -> Self {
        Self::begin_capped(root, scope, source.into(), MAX_ENTRIES).await
    }

    async fn begin_capped(
        root: &Path,
        scope: Option<&str>,
        source: CallSource,
        max_entries: usize,
    ) -> Self {
        let window = begin_window(root, scope);
        let root = root.to_path_buf();
        let began = SystemTime::now();
        let ((before, project_whole), (uploads, uploads_whole)) = {
            let root = root.clone();
            tokio::task::spawn_blocking(move || {
                (
                    snapshot_counted(&root, max_entries),
                    snapshot_counted(&root.join(UPLOADS_DIR), MAX_UPLOAD_ENTRIES),
                )
            })
            .await
            // Nothing is known of a folder that could not be read at all.
            .unwrap_or_else(|_| (Default::default(), Default::default()))
        };
        let beyond = Beyond {
            began,
            project: !project_whole,
            uploads: !uploads_whole,
        };
        let (preimages, contents) = {
            let (before, root, source) = (before.clone(), root.clone(), source.clone());
            tokio::task::spawn_blocking(move || {
                (
                    capture_text_preimages(&before, &root, &source.text),
                    contents_to_replace(&source, &root, &before),
                )
            })
            .await
            .unwrap_or_default()
        };
        let CallSource {
            text: source,
            script,
            ..
        } = source;
        Self {
            root,
            source,
            script,
            window,
            before,
            uploads,
            preimages,
            contents,
            reported_reads: Vec::new(),
            beyond,
            max_entries,
        }
    }

    /// Adds the project files that the interpreter of the call reported
    /// opening for reading. They count beside the ones its code names: a
    /// report only adds, and one that is missing takes nothing away.
    pub fn read_as_reported(mut self, reported: Vec<String>) -> Self {
        self.reported_reads = reported;
        self
    }

    /// Diff against the post-call workspace. `reported` are the paths the
    /// kernel itself reported writing; they survive an ambiguity drop but
    /// never widen what the window check kept for unreported paths. Returns
    /// `None` when the call wrote nothing attributable.
    pub async fn finish(
        self,
        tool: &str,
        output: &str,
        success: bool,
        reported: &[String],
    ) -> Option<ProvenanceRecord> {
        self.finish_or_keep(tool, output, success, reported, false)
            .await
    }

    /// As `finish`, for a call that changed or used what its session holds in
    /// memory: it is recorded although it wrote no file, because a later call
    /// may make a figure from what this one loaded.
    pub async fn finish_in_session(
        self,
        tool: &str,
        output: &str,
        success: bool,
        reported: &[String],
    ) -> Option<ProvenanceRecord> {
        self.finish_or_keep(tool, output, success, reported, true)
            .await
    }

    async fn finish_or_keep(
        self,
        tool: &str,
        output: &str,
        success: bool,
        reported: &[String],
        keep_unwritten: bool,
    ) -> Option<ProvenanceRecord> {
        let Self {
            root,
            source,
            script,
            window,
            before,
            uploads,
            preimages,
            contents,
            reported_reads,
            beyond,
            max_entries,
        } = self;
        let (after, uploads_after) = {
            let root = root.clone();
            tokio::task::spawn_blocking(move || {
                (snapshot_capped(&root, max_entries), uploads_snapshot(&root))
            })
            .await
            .unwrap_or_default()
        };
        let finished = window.finish();
        // A saved script is read for what it opens, like one a command runs. A
        // path that it only mentions is not one it read.
        let naming = if script.is_some() { "" } else { &source };
        let (mut written, mut read) = diff(&before, &after, &root, naming);
        retain_unambiguous_writes(&mut written, &after, &root, &source, &finished);
        augment_written_paths(tool, &root, &source, success, &preimages, &mut written);
        union_reported_writes(&mut written, reported);
        if written.is_empty() && !keep_unwritten {
            return None;
        }
        let uploads = unchanged(&uploads, &uploads_after, &root);
        let code = normalize_path_text(naming);
        read.extend(
            uploads
                .iter()
                .filter(|path| mentions_path_token(&code, &normalize_path_text(path)))
                .cloned(),
        );
        // What the scripts of the call opened.
        let opened = {
            let mut unchanged = unchanged(&before, &after, &root);
            unchanged.extend(uploads);
            read.extend(reads_as_reported(&reported_reads, &unchanged));
            if !reported_reads.is_empty() {
                let (root, known) = (root.clone(), unchanged.clone());
                read.extend(
                    tokio::task::spawn_blocking(move || {
                        beyond.settled(&root, &reported_reads, &known)
                    })
                    .await
                    .unwrap_or_default(),
                );
            }
            let written = written.clone();
            let (tool, source, root) = (tool.to_string(), source.clone(), root.clone());
            tokio::task::spawn_blocking(move || {
                crate::script_inputs::opened(
                    &tool,
                    &source,
                    script.as_deref(),
                    &root,
                    unchanged.iter().chain(&written),
                )
            })
            .await
            .unwrap_or_default()
        };
        read.retain(|path| !written.contains(path));
        let mut files_before = Vec::new();
        for file in opened {
            if written.contains(&file.path) {
                // Written first, the file is the call's own.
                let path = root.join(&file.path);
                if !file.as_before || !before.keys().any(|known| same_path(known, &path)) {
                    continue;
                }
                let identity = relative_identity(&file.path);
                files_before.extend(
                    contents
                        .iter()
                        .find(|content| relative_identity(&content.path) == identity)
                        .map(|content| FileContent {
                            path: file.path.clone(),
                            ..content.clone()
                        }),
                );
            }
            read.push(file.path);
        }
        read.sort();
        read.dedup();
        let file_changes = undo_file_changes(&before, &root, &written, &preimages);
        Some(ProvenanceRecord {
            tool: tool.to_string(),
            language: language_of(tool),
            source,
            output: output.to_string(),
            success,
            files_written: written,
            files_read: read,
            files_before,
            file_changes,
            environment: None,
            session: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unique per-test directory so parallel test runs never collide.
    fn unique_tmp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wisp_prov_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_written_and_read_and_skips_git() {
        let tmp = unique_tmp("snap");
        std::fs::create_dir_all(tmp.join(".git")).unwrap();
        std::fs::write(tmp.join("data.csv"), b"x").unwrap();
        std::fs::write(tmp.join(".git/HEAD"), b"x").unwrap();
        let before = snapshot(&tmp);
        assert!(
            !before.keys().any(|p| p.ends_with("HEAD")),
            ".git must be skipped"
        );
        std::fs::write(tmp.join("out.png"), b"y").unwrap();
        let after = snapshot(&tmp);
        let (w, r) = diff(
            &before,
            &after,
            &tmp,
            "df=read_csv('data.csv'); savefig('out.png')",
        );
        assert!(w.contains(&"out.png".to_string()));
        assert!(r.contains(&"data.csv".to_string()));
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn a_record_names_what_the_script_of_the_call_opened() {
        let root = unique_tmp("script");
        std::fs::write(root.join("counts.csv"), "1").unwrap();
        std::fs::write(root.join("cache.csv"), "1").unwrap();
        std::fs::write(
            root.join("plot.R"),
            "x <- read.csv('counts.csv')\nwrite.csv(x, 'cache.csv')\n\
             read.csv('cache.csv')\nread.csv('gone.csv')\npng('a.png')",
        )
        .unwrap();
        let capture = Capture::begin(&root, None, "Rscript plot.R").await;
        std::fs::write(root.join("a.png"), "png").unwrap();
        let reported = ["cache.csv".to_string()];
        let record = capture.finish("shell", "", true, &reported).await.unwrap();
        assert_eq!(record.files_written, ["a.png", "cache.csv"]);
        assert_eq!(record.files_read, ["counts.csv", "plot.R"]);

        // A call that writes nothing leaves no record, whatever it opened.
        let capture = Capture::begin(&root, None, "Rscript plot.R").await;
        assert!(capture.finish("shell", "", true, &[]).await.is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_file_the_interpreter_reports_reading_counts_whatever_the_code_calls_it() {
        let root = unique_tmp("reported_reads");
        for folder in ["data", "uploads", ".git"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for name in [
            "data/counts.csv",
            "data/Cells.h5ad",
            "data/unread.csv",
            "data/rewritten.csv",
            "uploads/sheet.csv",
            ".git/HEAD",
        ] {
            std::fs::write(root.join(name), name).unwrap();
        }
        // The path was set by an earlier call: the code names no file.
        let code = "table = pd.read_csv(path)\nplot(table)";
        let read = [
            "data/counts.csv",
            // In the worker's spelling, kept in the snapshot's.
            "data\\Cells.h5ad",
            "uploads/sheet.csv",
            // Its own output, a file it changed, one that was not there
            // before, and one the snapshot never holds.
            "figures/a.png",
            "data/rewritten.csv",
            "data/gone.csv",
            ".git/HEAD",
        ]
        .map(str::to_owned);
        let capture = Capture::begin(&root, None, CallSource::from(code)).await;
        std::fs::create_dir_all(root.join("figures")).unwrap();
        std::fs::write(root.join("figures/a.png"), "png").unwrap();
        std::fs::write(root.join("data/rewritten.csv"), "changed").unwrap();
        let written = ["figures/a.png".to_owned(), "data/rewritten.csv".to_owned()];
        let record = capture
            .read_as_reported(read.to_vec())
            .finish("python", "", true, &written)
            .await
            .unwrap();
        assert_eq!(
            record.files_written,
            ["data/rewritten.csv", "figures/a.png"]
        );
        assert_eq!(
            record.files_read,
            ["data/Cells.h5ad", "data/counts.csv", "uploads/sheet.csv"]
        );
        assert!(record.files_before.is_empty());

        // Without a report the record is what it was: nothing the code names.
        let capture = Capture::begin(&root, None, CallSource::from(code)).await;
        std::fs::write(root.join("figures/b.png"), "png").unwrap();
        let record = capture.finish("python", "", true, &[]).await.unwrap();
        assert!(record.files_read.is_empty());

        // A call that only loads data into its session is on record with
        // what it read, though it wrote nothing.
        let capture = Capture::begin(&root, None, CallSource::from("adata = load(path)")).await;
        let record = capture
            .read_as_reported(vec!["data/Cells.h5ad".into()])
            .finish_in_session("python", "", true, &[])
            .await
            .unwrap();
        assert!(record.files_written.is_empty());
        assert_eq!(record.files_read, ["data/Cells.h5ad"]);
        assert_eq!(
            reported_read_skip_dirs(),
            [".git", ".venv", "node_modules", ".wisp", "__pycache__"]
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// A project with more files than the snapshot takes: a file the
    /// snapshot did not get to still counts when the interpreter read it and
    /// it was written well before the call.
    #[tokio::test]
    async fn a_reported_read_beyond_the_snapshot_counts_when_it_was_there_before() {
        let root = unique_tmp("reported_beyond");
        for folder in ["data", "uploads", "node_modules/pkg", "data/uploads"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let names = [
            "data/counts.csv",
            "data/seen.csv",
            "uploads/sheet.csv",
            "node_modules/pkg/index.csv",
            "data/uploads/nested.csv",
        ];
        for name in names {
            std::fs::write(root.join(name), name).unwrap();
        }
        let reported: Vec<String> = names
            .iter()
            .map(|name| name.to_string())
            .chain(["data/gone.csv", "../outside.csv", "data"].map(str::to_owned))
            .collect();
        let seen = ["data/seen.csv".to_owned()];
        let settled = SystemTime::now() + Duration::from_secs(60);
        let beyond = |began, project, uploads| Beyond {
            began,
            project,
            uploads,
        };
        assert_eq!(
            beyond(settled, true, true).settled(&root, &reported, &seen),
            ["data/counts.csv", "uploads/sheet.csv"]
        );
        assert_eq!(
            beyond(settled, true, false).settled(&root, &reported, &seen),
            ["data/counts.csv"]
        );
        assert_eq!(
            beyond(settled, false, true).settled(&root, &reported, &seen),
            ["uploads/sheet.csv"]
        );
        // A whole snapshot would have held them, and a file written as the
        // call began may be the call's own.
        assert!(beyond(settled, false, false)
            .settled(&root, &reported, &seen)
            .is_empty());
        assert!(beyond(SystemTime::now(), true, true)
            .settled(&root, &reported, &seen)
            .is_empty());

        // Through a record. A snapshot of three entries ends in the project
        // folder itself, before anything in `data`.
        let long_ago = SystemTime::now() - Duration::from_secs(3600);
        for name in ["data/counts.csv", "data/seen.csv"] {
            let file = std::fs::File::options()
                .write(true)
                .open(root.join(name))
                .unwrap();
            file.set_modified(long_ago).unwrap();
        }
        std::fs::write(root.join("notes.md"), "notes").unwrap();
        let source = CallSource::from("plot(load(path))");
        for (max_entries, read) in [
            // Beyond the snapshot, a file that something unpacked during the
            // call with its old time cannot be told from one that was there.
            (3, vec!["data/counts.csv", "data/seen.csv"]),
            // A whole snapshot knows that it changed, so the call did not
            // read it as it was before.
            (MAX_ENTRIES, vec!["data/counts.csv"]),
        ] {
            let capture = Capture::begin_capped(&root, None, source.clone(), max_entries).await;
            assert_eq!(capture.beyond.project, max_entries == 3);
            assert!(!capture.beyond.uploads);
            std::fs::remove_file(root.join("data/seen.csv")).unwrap();
            let file = std::fs::File::create(root.join("data/seen.csv")).unwrap();
            file.set_modified(long_ago - Duration::from_secs(max_entries as u64))
                .unwrap();
            drop(file);
            let record = capture
                .read_as_reported(vec!["data/counts.csv".into(), "data/seen.csv".into()])
                .finish("python", "", true, &["notes.md".to_owned()])
                .await
                .unwrap();
            assert_eq!(record.files_read, read, "{max_entries}");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_snapshot_says_whether_it_holds_every_file() {
        let root = unique_tmp("snapshot_whole");
        for name in ["a", "b", "c"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        let (files, whole) = snapshot_counted(&root, 3);
        assert!(whole && files.len() == 3);
        let (files, whole) = snapshot_counted(&root, 2);
        assert!(!whole && files.len() == 2);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_saved_script_is_recorded_with_its_code_and_what_it_opened() {
        let root = unique_tmp("script_path");
        for name in ["counts.csv", "old.csv"] {
            std::fs::write(root.join(name), "1").unwrap();
        }
        std::fs::create_dir_all(root.join("analysis")).unwrap();
        let code = "x <- read.csv('counts.csv')  # was old.csv\npng('a.png')";
        std::fs::write(root.join("analysis/plot.R"), code).unwrap();
        let args = serde_json::json!({ "code": "", "script_path": "./analysis/plot.R" });
        let source = CallSource::of(&root, "r", &args);
        assert_eq!(source.script.as_deref(), Some("analysis/plot.R"));

        let capture = Capture::begin(&root, None, source).await;
        std::fs::write(root.join("a.png"), "png").unwrap();
        let record = capture.finish("r", "", true, &[]).await.unwrap();
        assert_eq!(record.source, code);
        assert_eq!(record.files_written, ["a.png"]);
        assert_eq!(record.files_read, ["analysis/plot.R", "counts.csv"]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_file_read_and_then_rewritten_is_recorded_with_what_it_held() {
        let root = unique_tmp("rewritten");
        for name in ["cells.h5ad", "markers.csv", "tmp.csv"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        let code = "a = ad.read_h5ad('cells.h5ad')\n\
                    m = pd.read_csv('markers.csv')\n\
                    m.to_csv('tmp.csv')\npd.read_csv('tmp.csv')\n\
                    a.write('cells.h5ad')\na.write('new.h5ad')\nad.read_h5ad('new.h5ad')";
        let reported = ["cells.h5ad", "new.h5ad", "tmp.csv"].map(str::to_owned);
        for known in [true, false] {
            std::fs::write(root.join("cells.h5ad"), "cells.h5ad").unwrap();
            std::fs::remove_file(root.join("new.h5ad")).ok();
            let source = if known {
                CallSource::of(&root, "python", &serde_json::json!({ "code": code }))
            } else {
                CallSource::from(code)
            };
            let capture = Capture::begin(&root, None, source).await;
            for name in &reported {
                std::fs::write(root.join(name), "written by the call").unwrap();
            }
            let record = capture.finish("python", "", true, &reported).await.unwrap();
            assert_eq!(record.files_written, reported);
            // Neither the file it made nor the one it wrote first.
            assert_eq!(record.files_read, ["cells.h5ad", "markers.csv"]);
            let before = FileContent {
                path: "cells.h5ad".into(),
                sha256: sha256_hex(b"cells.h5ad"),
                size_bytes: 10,
            };
            let before = if known { vec![before] } else { Vec::new() };
            assert_eq!(record.files_before, before);
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn only_a_script_the_runtime_would_run_is_read_for_its_code() {
        let parent = unique_tmp("script_source");
        let root = parent.join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(parent.join("outside.py"), "secret").unwrap();
        std::fs::write(root.join("run.py"), "print(1)").unwrap();
        let of = |tool: &str, args: serde_json::Value| CallSource::of(&root, tool, &args);
        for path in [
            serde_json::json!("../outside.py"),
            serde_json::json!(parent.join("outside.py")),
            serde_json::json!("missing.py"),
            serde_json::json!("."),
            serde_json::json!(""),
            serde_json::json!(7),
        ] {
            let args = serde_json::json!({ "script_path": path });
            let source = of("python", args);
            assert_eq!((source.text.as_str(), source.script), ("", None));
        }
        // Inline code is what ran, and only the runtimes take a script.
        assert_eq!(
            of("python", serde_json::json!({ "code": "x = 1" })),
            CallSource {
                tool: "python".into(),
                ..CallSource::from("x = 1")
            }
        );
        let source = of("shell", serde_json::json!({ "script_path": "run.py" }));
        assert_eq!((source.text.as_str(), source.script), ("", None));
        std::fs::remove_dir_all(&parent).ok();
    }

    #[tokio::test]
    async fn attachments_are_recorded_as_read_but_never_as_written() {
        let root = unique_tmp("uploads_read");
        std::fs::create_dir_all(root.join("uploads/lab")).unwrap();
        std::fs::create_dir_all(root.join("uploads/.git")).unwrap();
        for name in ["counts.csv", "meta.csv", "clean.csv", "other.csv"] {
            std::fs::write(root.join("uploads").join(name), "1").unwrap();
        }
        std::fs::write(root.join("uploads/lab/mail.csv"), "1").unwrap();
        std::fs::write(root.join("uploads/.git/x.csv"), "1").unwrap();
        std::fs::write(
            root.join("uploads/plot.R"),
            "x <- read.csv(file.path('uploads', 'meta.csv'))  # not other.csv\n\
             write.csv(x, 'uploads/clean.csv')\nggsave('a.png')",
        )
        .unwrap();
        let source = "cat uploads/counts.csv uploads/lab/mail.csv uploads/.git/x.csv \
                      uploads/new.csv; Rscript uploads/plot.R; touch uploads/clean.csv";
        let capture = Capture::begin(&root, None, source).await;
        assert!(!capture
            .before
            .keys()
            .any(|path| path.starts_with(root.join("uploads"))));
        std::fs::write(root.join("a.png"), "png").unwrap();
        // Written by the call, so not known to be what it read.
        std::fs::write(root.join("uploads/new.csv"), "1").unwrap();
        let clean = std::fs::File::options()
            .write(true)
            .open(root.join("uploads/clean.csv"))
            .unwrap();
        clean
            .set_modified(SystemTime::now() + Duration::from_secs(10))
            .unwrap();
        let reported = ["uploads/clean.csv".to_string()];
        let record = capture.finish("shell", "", true, &reported).await.unwrap();
        assert_eq!(
            record.files_read,
            [
                "uploads/counts.csv",
                "uploads/lab/mail.csv",
                "uploads/meta.csv",
                "uploads/plot.R"
            ]
        );
        assert_eq!(record.files_written, ["a.png"]);
        let undo: Vec<&str> = record
            .file_changes
            .iter()
            .map(|c| c.path.as_str())
            .collect();
        assert_eq!(undo, ["a.png"]);

        // Changing attachments alone still leaves no record.
        let capture = Capture::begin(&root, None, "touch uploads/more.csv").await;
        std::fs::write(root.join("uploads/more.csv"), "1").unwrap();
        assert!(capture.finish("shell", "", true, &[]).await.is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn r_is_a_producing_language_with_code_source() {
        assert!(is_producing("r"));
        assert_eq!(language_of("r"), "r");
        assert_eq!(
            source_of("r", &serde_json::json!({"code": "png('plot.png')"})),
            "png('plot.png')"
        );
    }

    #[test]
    fn file_mutation_tools_are_producing_with_path_source() {
        for tool in ["write", "edit", "generate_image", "generate_video"] {
            assert!(is_producing(tool));
            assert_eq!(
                source_of(tool, &serde_json::json!({"path": "results/table.csv"})),
                "results/table.csv"
            );
        }
        assert!(is_producing("suggest_docx_edit"));
        assert_eq!(
            source_of(
                "suggest_docx_edit",
                &serde_json::json!({
                    "path": "original.docx", "output_path": "review.docx"
                })
            ),
            "review.docx"
        );
    }

    #[test]
    fn docx_review_outputs_are_attributed_even_in_snapshot_excluded_uploads() {
        let root = unique_tmp("docx_provenance");
        std::fs::create_dir(root.join("uploads")).unwrap();
        std::fs::write(root.join("uploads/review.docx"), b"PK").unwrap();
        let mut written = Vec::new();
        augment_written_paths(
            "suggest_docx_edit",
            &root,
            "uploads/review.docx",
            true,
            &BTreeMap::new(),
            &mut written,
        );
        assert_eq!(written, vec!["uploads/review.docx"]);
        written.clear();
        augment_written_paths(
            "suggest_docx_edit",
            &root,
            "uploads/review.docx",
            false,
            &BTreeMap::new(),
            &mut written,
        );
        assert!(written.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn snapshot_caps_entries_inside_a_wide_directory() {
        let tmp = unique_tmp("wide");
        for name in ["a", "b", "c"] {
            std::fs::write(tmp.join(name), b"x").unwrap();
        }

        assert_eq!(snapshot_capped(&tmp, 2).len(), 2);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn undo_captures_existing_and_new_markdown_but_not_word() {
        let tmp = unique_tmp("undo_text");
        std::fs::write(tmp.join("notes.md"), "before\n").unwrap();
        let before = snapshot(&tmp);
        let preimages = capture_text_preimages(&before, &tmp, "edit notes.md");

        std::fs::write(tmp.join("notes.md"), "after\n").unwrap();
        std::fs::write(tmp.join("summary.md"), "new\n").unwrap();
        std::fs::write(tmp.join("paper.docx"), b"PK\x03\x04").unwrap();
        let written = vec!["notes.md".into(), "summary.md".into(), "paper.docx".into()];
        let changes = undo_file_changes(&before, &tmp, &written, &preimages);

        assert!(changes[0].reversible);
        assert_eq!(changes[0].before_text.as_deref(), Some("before\n"));
        assert!(changes[1].reversible);
        assert!(!changes[1].before_exists);
        assert!(!changes[2].reversible);
        assert!(changes[2].reason.as_deref().unwrap().contains("binary"));
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn existing_text_with_a_dynamic_destination_is_not_guessed() {
        let tmp = unique_tmp("undo_dynamic");
        std::fs::write(tmp.join("notes.md"), "before\n").unwrap();
        let before = snapshot(&tmp);
        let preimages = capture_text_preimages(&before, &tmp, "run generated destination");
        std::fs::write(tmp.join("notes.md"), "after\n").unwrap();
        let changes = undo_file_changes(&before, &tmp, &["notes.md".into()], &preimages);

        assert!(!changes[0].reversible);
        assert!(changes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("not captured"));
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn overlapping_producing_windows_see_each_other() {
        let root = unique_tmp("windows_overlap");
        let first = begin_window(&root, Some("session-a"));
        let second = begin_window(&root, Some("session-b"));

        assert_eq!(second.finish().foreign.len(), 1);
        // The ended second window still overlapped the first one.
        assert_eq!(first.finish().foreign.len(), 1);

        // With everything closed, a later window starts clean.
        assert!(begin_window(&root, None).finish().foreign.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn windows_on_different_roots_never_overlap() {
        let root_a = unique_tmp("windows_root_a");
        let root_b = unique_tmp("windows_root_b");
        let a = begin_window(&root_a, None);
        let b = begin_window(&root_b, None);
        assert!(a.finish().foreign.is_empty());
        assert!(b.finish().foreign.is_empty());
        std::fs::remove_dir_all(&root_a).ok();
        std::fs::remove_dir_all(&root_b).ok();
    }

    #[test]
    fn dropping_a_window_without_finish_deregisters_it() {
        let root = unique_tmp("windows_drop");
        let abandoned = begin_window(&root, None);
        let survivor = begin_window(&root, None);
        drop(abandoned);
        assert_eq!(survivor.finish().foreign.len(), 1);
        assert!(begin_window(&root, None).finish().foreign.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    /// One conversation's parallel subagents share a scope, so their mutual
    /// overlap must not suppress each other's attribution (#911 case 5).
    /// Scopeless windows keep the safe default: everyone is foreign.
    #[test]
    fn same_scope_windows_are_not_foreign() {
        let root = unique_tmp("windows_scope");
        let parent = begin_window(&root, Some("conversation-1"));
        let sibling = begin_window(&root, Some("conversation-1"));
        let stranger = begin_window(&root, Some("conversation-2"));
        let scopeless = begin_window(&root, None);

        assert_eq!(sibling.finish().foreign.len(), 2);
        assert_eq!(parent.finish().foreign.len(), 2);
        assert_eq!(stranger.finish().foreign.len(), 3);
        assert_eq!(scopeless.finish().foreign.len(), 3);
        std::fs::remove_dir_all(&root).ok();
    }

    fn window_over(mtime: SystemTime, foreign: Vec<(SystemTime, SystemTime)>) -> FinishedWindow {
        FinishedWindow {
            started: mtime - Duration::from_secs(1),
            ended: mtime + Duration::from_secs(1),
            foreign,
        }
    }

    #[test]
    fn concurrent_overlap_keeps_only_provable_writes() {
        let tmp = unique_tmp("overlap_filter");
        std::fs::write(tmp.join("named.txt"), b"mine").unwrap();
        std::fs::write(tmp.join("foreign.png"), b"theirs").unwrap();
        std::fs::write(tmp.join("old_plot.png"), b"mine too").unwrap();
        let after = snapshot(&tmp);
        let mtime = after[&tmp.join("foreign.png")];

        // No foreign overlap: everything survives.
        let mut written = vec![
            "foreign.png".to_string(),
            "named.txt".to_string(),
            "old_plot.png".to_string(),
        ];
        retain_unambiguous_writes(
            &mut written,
            &after,
            &tmp,
            "open('named.txt','w')",
            &window_over(mtime, Vec::new()),
        );
        assert_eq!(written.len(), 3);

        // A foreign call was in flight when these files changed: only the
        // source-named file survives.
        let inside = window_over(
            mtime,
            vec![(
                mtime - Duration::from_secs(1),
                mtime + Duration::from_secs(1),
            )],
        );
        let mut written = vec!["foreign.png".to_string(), "named.txt".to_string()];
        retain_unambiguous_writes(&mut written, &after, &tmp, "open('named.txt','w')", &inside);
        assert_eq!(written, vec!["named.txt".to_string()]);

        // A change inside this call's own window but outside every foreign
        // window stays attributed.
        let outside = window_over(
            mtime,
            vec![(
                mtime + Duration::from_secs(60),
                mtime + Duration::from_secs(120),
            )],
        );
        let mut written = vec!["old_plot.png".to_string()];
        retain_unambiguous_writes(&mut written, &after, &tmp, "print('hi')", &outside);
        assert_eq!(written, vec!["old_plot.png".to_string()]);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// #911 case 3: files extracted with backdated mtimes fall outside every
    /// window, so a bystander call whose diff picked them up must not claim
    /// them — the mtime cannot prove this call wrote them.
    #[test]
    fn backdated_mtimes_are_not_credited_during_overlap() {
        let tmp = unique_tmp("overlap_backdated");
        std::fs::write(tmp.join("old_fig.png"), b"extracted").unwrap();
        let mut after = snapshot(&tmp);
        let now = SystemTime::now();
        let day_ago = now - Duration::from_secs(86_400);
        after.insert(tmp.join("old_fig.png"), day_ago);

        let window = window_over(
            now,
            vec![(now - Duration::from_secs(30), now + Duration::from_secs(30))],
        );
        let mut written = vec!["old_fig.png".to_string()];
        retain_unambiguous_writes(&mut written, &after, &tmp, "time.sleep(60)", &window);
        assert!(
            written.is_empty(),
            "a backdated mtime proves nothing about this call"
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// #911 case 2: a Windows path escaped in program text
    /// (`open("out\\b_named.txt", ...)`) still counts as naming the file.
    #[test]
    fn escaped_backslash_paths_count_as_named() {
        let tmp = unique_tmp("overlap_backslash");
        std::fs::create_dir_all(tmp.join("out")).unwrap();
        std::fs::write(tmp.join("out/b_named.txt"), b"backslash").unwrap();
        let after = snapshot(&tmp);
        let mtime = after[&tmp.join("out/b_named.txt")];

        let window = window_over(mtime, vec![(mtime, mtime + Duration::from_secs(60))]);
        let mut written = vec!["out/b_named.txt".to_string()];
        retain_unambiguous_writes(
            &mut written,
            &after,
            &tmp,
            r#"open("out\\b_named.txt", "w").write("backslash")"#,
            &window,
        );
        assert_eq!(written, vec!["out/b_named.txt".to_string()]);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// #911 case 4: naming `final_results.csv` must not also claim
    /// `results.csv` written by a concurrent foreign call.
    #[test]
    fn substring_of_a_named_path_is_not_named() {
        let tmp = unique_tmp("overlap_substring");
        std::fs::write(tmp.join("final_results.csv"), b"A").unwrap();
        std::fs::write(tmp.join("results.csv"), b"B").unwrap();
        let after = snapshot(&tmp);
        let mtime = after[&tmp.join("results.csv")];

        let window = window_over(
            mtime,
            vec![(
                mtime - Duration::from_secs(1),
                mtime + Duration::from_secs(1),
            )],
        );
        let mut written = vec!["final_results.csv".to_string(), "results.csv".to_string()];
        retain_unambiguous_writes(
            &mut written,
            &after,
            &tmp,
            "open('final_results.csv','w').write('A')",
            &window,
        );
        assert_eq!(written, vec!["final_results.csv".to_string()]);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// #937: a computed-name path dropped by foreign overlap is restored
    /// when the kernel reports it; the literal-named sibling stays too.
    #[test]
    fn kernel_reported_computed_name_survives_foreign_overlap() {
        let tmp = unique_tmp("937_repro");
        std::fs::write(tmp.join("fig_1.png"), b"computed").unwrap();
        std::fs::write(tmp.join("fig_2.png"), b"literal").unwrap();
        let after = snapshot(&tmp);
        let mtime = after[&tmp.join("fig_1.png")];
        let window = window_over(
            mtime,
            vec![(
                mtime - Duration::from_secs(1),
                mtime + Duration::from_secs(1),
            )],
        );
        let mut written = vec!["fig_1.png".to_string(), "fig_2.png".to_string()];
        retain_unambiguous_writes(
            &mut written,
            &after,
            &tmp,
            "open('fig_2.png','w'); name = f'fig_{1}.png'; open(name,'w')",
            &window,
        );
        assert_eq!(written, vec!["fig_2.png".to_string()]);
        union_reported_writes(&mut written, &["fig_1.png".to_string()]);
        assert_eq!(
            written,
            vec!["fig_1.png".to_string(), "fig_2.png".to_string()]
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Reports must not weaken #935 for paths they do not cover.
    #[test]
    fn unreported_ambiguous_path_stays_dropped() {
        let tmp = unique_tmp("937_control");
        std::fs::write(tmp.join("fig_1.png"), b"computed").unwrap();
        std::fs::write(tmp.join("fig_2.png"), b"literal").unwrap();
        let after = snapshot(&tmp);
        let mtime = after[&tmp.join("fig_1.png")];
        let window = window_over(
            mtime,
            vec![(
                mtime - Duration::from_secs(1),
                mtime + Duration::from_secs(1),
            )],
        );
        let mut written = vec!["fig_1.png".to_string(), "fig_2.png".to_string()];
        retain_unambiguous_writes(
            &mut written,
            &after,
            &tmp,
            "open('fig_2.png','w'); name = f'fig_{1}.png'; open(name,'w')",
            &window,
        );
        assert_eq!(written, vec!["fig_2.png".to_string()]);
        union_reported_writes(&mut written, &[]);
        assert_eq!(written, vec!["fig_2.png".to_string()]);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// A report bypasses the snapshot, so every directory the snapshot skips
    /// must be skipped here too. `__pycache__` is the one that fires in
    /// ordinary use: importing a project-local module writes bytecode the
    /// diff would never have shown.
    #[test]
    fn reported_writes_under_skipped_dirs_never_enter_the_record() {
        let mut written = vec!["out/fig.png".to_string()];
        union_reported_writes(
            &mut written,
            &[
                "__pycache__/helper.cpython-312.pyc".to_string(),
                "src/__pycache__/helper.cpython-312.pyc".to_string(),
                ".venv/lib/python3.12/site-packages/pkg/mod.py".to_string(),
                ".git/index".to_string(),
                ".wisp/tool-output/spill.txt".to_string(),
                "uploads/raw.csv".to_string(),
                "node_modules/x/index.js".to_string(),
                "results/table.csv".to_string(),
            ],
        );
        assert_eq!(
            written,
            vec!["out/fig.png".to_string(), "results/table.csv".to_string()]
        );
    }

    /// Only parent directories gate inclusion. A file whose own name matches
    /// a skipped directory is a normal project file.
    #[test]
    fn reported_leaf_named_like_a_skipped_dir_is_kept() {
        let mut written = Vec::new();
        union_reported_writes(
            &mut written,
            &["uploads".to_string(), "notes/.git".to_string()],
        );
        assert_eq!(
            written,
            vec!["notes/.git".to_string(), "uploads".to_string()]
        );
    }

    #[test]
    fn union_keeps_diff_spelling_for_the_same_identity() {
        let mut written = vec!["out/b.txt".to_string()];
        union_paths_by_identity(&mut written, &[r"out\b.txt".to_string()]);
        assert_eq!(written, vec!["out/b.txt".to_string()]);
    }

    #[test]
    fn all_duplicate_report_leaves_written_byte_identical() {
        let mut written = vec![
            "c.txt".to_string(),
            "a.txt".to_string(),
            r"b\d.txt".to_string(),
        ];
        let before = written.clone();
        union_paths_by_identity(&mut written, &["a.txt".to_string(), "b/d.txt".to_string()]);
        assert_eq!(written, before);
    }

    #[test]
    fn empty_report_leaves_written_byte_identical() {
        let mut written = vec![
            "a.txt".to_string(),
            "c.txt".to_string(),
            "b.txt".to_string(),
        ];
        let before = written.clone();
        union_paths_by_identity(&mut written, &[]);
        assert_eq!(written, before);
    }

    #[test]
    fn path_token_matching_respects_boundaries() {
        assert!(mentions_path_token("open('results.csv')", "results.csv"));
        assert!(mentions_path_token("save ./results.csv now", "results.csv"));
        assert!(mentions_path_token("open(\"out/b.txt\")", "out/b.txt"));
        assert!(!mentions_path_token(
            "open('final_results.csv')",
            "results.csv"
        ));
        assert!(!mentions_path_token("results.csv.bak", "results.csv"));
        assert!(!mentions_path_token("myout/b.txt", "out/b.txt"));
        assert!(!mentions_path_token("nested/out/b.txt", "out/b.txt"));
        assert!(!mentions_path_token("anything", ""));
        // Escaped separators normalize to the same token.
        assert!(mentions_path_token(
            &normalize_path_text(r#"open("out\\b.txt")"#),
            &normalize_path_text("out/b.txt")
        ));
    }

    #[test]
    fn changed_preimages_do_not_depend_on_mtime_resolution() {
        let tmp = unique_tmp("undo_timestamp");
        std::fs::write(tmp.join("notes.md"), "before\n").unwrap();
        let before = snapshot(&tmp);
        let preimages = capture_text_preimages(&before, &tmp, "notes.md");
        std::fs::write(tmp.join("notes.md"), "after\n").unwrap();

        let mut written = Vec::new();
        augment_written_paths("shell", &tmp, "notes.md", true, &preimages, &mut written);
        assert_eq!(written, vec!["notes.md"]);
        std::fs::remove_dir_all(&tmp).ok();
    }
}
