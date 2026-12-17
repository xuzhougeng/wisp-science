use super::{
    build_project_summary, exploration_commands, workspace_manifest, workspace_scan, AppState,
    ProjectSummary,
};
use crate::workspace_surface::WorkspaceSurface;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};

const ARCHIVE_KIND: &str = "wisp-project";
const ARCHIVE_VERSION: u32 = 1;
const MANIFEST_PATH: &str = "manifest.json";
const DATABASE_PATH: &str = "metadata/project.sqlite";
const WORKSPACE_PREFIX: &str = "workspace";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const PROJECT_TRANSFER_PROGRESS_EVENT: &str = "project-transfer-progress";
const COPY_PROGRESS_INTERVAL: u64 = 1024 * 1024;
const PROGRESS_EVENT_INTERVAL: Duration = Duration::from_millis(100);
const EXPORT_CANCELLED: &str = "Project export cancelled.";

/// Cancel flags of the WebView exports in flight, by project. The project's
/// exclusive activity lock allows at most one export per project at a time.
static EXPORT_CANCELS: LazyLock<Mutex<HashMap<String, Arc<AtomicBool>>>> =
    LazyLock::new(Default::default);

/// Makes a project's export cancellable for as long as it is alive.
struct ExportCancelRegistration {
    project_id: String,
    flag: Arc<AtomicBool>,
}

impl ExportCancelRegistration {
    fn register(project_id: &str) -> Self {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut cancels) = EXPORT_CANCELS.lock() {
            cancels.insert(project_id.to_owned(), flag.clone());
        }
        Self {
            project_id: project_id.to_owned(),
            flag,
        }
    }
}

impl Drop for ExportCancelRegistration {
    fn drop(&mut self) {
        if let Ok(mut cancels) = EXPORT_CANCELS.lock() {
            if cancels
                .get(&self.project_id)
                .is_some_and(|flag| Arc::ptr_eq(flag, &self.flag))
            {
                cancels.remove(&self.project_id);
            }
        }
    }
}

/// Ask the project's running export to stop. Returns false when none runs.
fn request_export_cancel(project_id: &str) -> bool {
    let Ok(cancels) = EXPORT_CANCELS.lock() else {
        return false;
    };
    let Some(flag) = cancels.get(project_id) else {
        return false;
    };
    flag.store(true, Ordering::SeqCst);
    true
}

/// Stop at the next checkpoint once the user cancelled. Staging guards then
/// remove the partial package, and the destination is never touched.
fn ensure_not_cancelled(reporter: Option<&TransferReporter>) -> Result<(), String> {
    if reporter.is_some_and(TransferReporter::is_cancelled) {
        Err(EXPORT_CANCELLED.into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectTransferProgress {
    pub(crate) direction: &'static str,
    pub(crate) stage: &'static str,
    pub(crate) project_id: Option<String>,
    pub(crate) completed_files: u64,
    pub(crate) total_files: Option<u64>,
    pub(crate) completed_bytes: u64,
    pub(crate) total_bytes: Option<u64>,
    pub(crate) current_path: Option<String>,
}

type ProgressSink = Arc<dyn Fn(ProjectTransferProgress) + Send + Sync>;

#[derive(Clone)]
struct TransferReporter {
    sink: ProgressSink,
    direction: &'static str,
    state: Arc<Mutex<TransferReporterState>>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct TransferReporterState {
    project_id: Option<String>,
    last_stage: Option<&'static str>,
    last_emit: Option<Instant>,
}

impl TransferReporterState {
    fn should_emit(&mut self, stage: &'static str, finished: bool, now: Instant) -> bool {
        let stage_changed = self.last_stage != Some(stage);
        let interval_elapsed = self
            .last_emit
            .is_none_or(|last| now.saturating_duration_since(last) >= PROGRESS_EVENT_INTERVAL);
        if !stage_changed && !finished && !interval_elapsed {
            return false;
        }
        self.last_stage = Some(stage);
        self.last_emit = Some(now);
        true
    }
}

impl TransferReporter {
    fn new(
        app: AppHandle,
        window: &WorkspaceSurface,
        direction: &'static str,
        project_id: Option<String>,
    ) -> Self {
        let window_label = window.label().to_string();
        let sink: ProgressSink = Arc::new(move |progress| {
            let _ = app.emit_to(&window_label, PROJECT_TRANSFER_PROGRESS_EVENT, progress);
        });
        Self::with_sink(sink, direction, project_id)
    }

    fn with_sink(sink: ProgressSink, direction: &'static str, project_id: Option<String>) -> Self {
        Self {
            sink,
            direction,
            state: Arc::new(Mutex::new(TransferReporterState {
                project_id,
                ..TransferReporterState::default()
            })),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = cancel;
        self
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn set_project_id(&self, project_id: String) {
        if let Ok(mut state) = self.state.lock() {
            state.project_id = Some(project_id);
        }
    }

    fn report(
        &self,
        stage: &'static str,
        completed_files: u64,
        total_files: Option<u64>,
        completed_bytes: u64,
        total_bytes: Option<u64>,
        current_path: Option<&str>,
    ) {
        // The card shows "Cancelling" until the command returns; stale
        // progress must not replace it.
        if self.is_cancelled() {
            return;
        }
        let finished = stage == "complete"
            || (total_files.is_some_and(|total| completed_files >= total)
                && total_bytes.is_some_and(|total| completed_bytes >= total));
        let project_id = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if !state.should_emit(stage, finished, Instant::now()) {
                return;
            }
            state.project_id.clone()
        };
        (self.sink)(ProjectTransferProgress {
            direction: self.direction,
            stage,
            project_id,
            completed_files,
            total_files,
            completed_bytes,
            total_bytes,
            current_path: current_path.map(str::to_owned),
        });
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectArchiveManifest {
    archive_kind: String,
    archive_version: u32,
    exported_at: String,
    source_os: String,
    source_app_version: String,
    project: ArchivedProject,
    contents: ArchivedContents,
    path_policy: ArchivedPathPolicy,
    skipped_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArchivedProject {
    id: String,
    name: String,
    description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ArchivedContents {
    workspace_files: u64,
    workspace_bytes: u64,
    #[serde(flatten)]
    records: wisp_store::ProjectTransferStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArchivedPathPolicy {
    workspace_paths: String,
    remote_references: String,
    machine_local_state: String,
}

#[derive(Debug, Clone)]
pub(super) enum WorkspaceEntryKind {
    File,
    Directory,
}

#[derive(Debug, Clone)]
pub(super) struct WorkspaceEntry {
    pub(super) source: PathBuf,
    pub(super) archive_path: String,
    pub(super) kind: WorkspaceEntryKind,
    pub(super) size: u64,
    pub(super) mode: Option<u32>,
}

#[derive(Default)]
pub(super) struct CollectedWorkspace {
    pub(super) entries: Vec<WorkspaceEntry>,
    pub(super) skipped_paths: Vec<String>,
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        for suffix in ["-wal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", self.0.to_string_lossy()));
            let _ = std::fs::remove_file(sidecar);
        }
    }
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn archive_component(raw: &str) -> String {
    let value = raw
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    let value = value.trim_matches(['.', '_', '-']);
    if value.is_empty() {
        "project".into()
    } else {
        value.into()
    }
}

pub(super) fn directory_component(raw: &str) -> String {
    let mut value = raw
        .trim()
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            {
                '-'
            } else {
                character
            }
        })
        .collect::<String>();
    while value.ends_with([' ', '.']) {
        value.pop();
    }
    if value.is_empty() {
        "wisp-project".into()
    } else {
        value
    }
}

pub(super) fn collect_workspace(
    root: &Path,
    excluded: &Path,
) -> Result<CollectedWorkspace, String> {
    collect_workspace_capped(root, excluded, workspace_scan::MAX_WORKSPACE_ENTRIES)
}

fn collect_workspace_capped(
    root: &Path,
    excluded: &Path,
    max_entries: usize,
) -> Result<CollectedWorkspace, String> {
    let mut collected = CollectedWorkspace::default();
    let nodes = workspace_scan::scan_workspace(
        root,
        &workspace_scan::WorkspaceScanOptions {
            excluded_roots: vec![excluded.to_path_buf()],
            max_entries,
            ..workspace_scan::WorkspaceScanOptions::default()
        },
    )?;
    for node in nodes {
        match node.kind {
            workspace_scan::WorkspaceNodeKind::Directory => {
                collected.entries.push(WorkspaceEntry {
                    source: node.path,
                    archive_path: node.relative_path,
                    kind: WorkspaceEntryKind::Directory,
                    size: 0,
                    mode: node.mode,
                });
            }
            workspace_scan::WorkspaceNodeKind::File => {
                collected.entries.push(WorkspaceEntry {
                    source: node.path,
                    archive_path: node.relative_path,
                    kind: WorkspaceEntryKind::File,
                    size: node.size_bytes,
                    mode: node.mode,
                });
            }
            workspace_scan::WorkspaceNodeKind::Symlink
            | workspace_scan::WorkspaceNodeKind::Other => {
                collected.skipped_paths.push(node.relative_path);
            }
        }
    }
    Ok(collected)
}

fn zip_options(mode: Option<u32>, large: bool) -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(large)
        .unix_permissions(mode.unwrap_or(0o644))
}

fn copy_with_progress<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    reporter: Option<&TransferReporter>,
    stage: &'static str,
    current_path: &str,
    completed_files: u64,
    total_files: u64,
    completed_bytes: u64,
    total_bytes: u64,
) -> std::io::Result<u64> {
    let mut buffer = [0u8; 64 * 1024];
    let mut copied = 0u64;
    let mut last_reported = 0u64;
    loop {
        if reporter.is_some_and(TransferReporter::is_cancelled) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                EXPORT_CANCELLED,
            ));
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        copied = copied.saturating_add(read as u64);
        if copied.saturating_sub(last_reported) >= COPY_PROGRESS_INTERVAL {
            if let Some(reporter) = reporter {
                reporter.report(
                    stage,
                    completed_files,
                    Some(total_files),
                    completed_bytes.saturating_add(copied),
                    Some(total_bytes),
                    Some(current_path),
                );
            }
            last_reported = copied;
        }
    }
    Ok(copied)
}

fn project_manifest(
    project: ArchivedProject,
    stats: &wisp_store::ProjectTransferStats,
    workspace_files: u64,
    workspace_bytes: u64,
    skipped_paths: Vec<String>,
) -> ProjectArchiveManifest {
    ProjectArchiveManifest {
        archive_kind: ARCHIVE_KIND.into(),
        archive_version: ARCHIVE_VERSION,
        exported_at: chrono::Utc::now().to_rfc3339(),
        source_os: std::env::consts::OS.into(),
        source_app_version: env!("CARGO_PKG_VERSION").into(),
        project,
        contents: ArchivedContents {
            workspace_files,
            workspace_bytes,
            records: stats.clone(),
        },
        path_policy: ArchivedPathPolicy {
            workspace_paths: "relative-forward-slash".into(),
            remote_references: "preserved-not-reconnected".into(),
            machine_local_state: "excluded".into(),
        },
        skipped_paths,
    }
}

fn write_project_archive(
    destination: &Path,
    database: &Path,
    workspace: &Path,
    excluded: &Path,
    project: ArchivedProject,
    stats: &wisp_store::ProjectTransferStats,
    reporter: Option<&TransferReporter>,
) -> Result<(), String> {
    if let Some(reporter) = reporter {
        reporter.report("scanning", 0, None, 0, None, None);
    }
    let collected = collect_workspace(workspace, excluded)?;
    let total_files = collected
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, WorkspaceEntryKind::File))
        .count() as u64;
    let total_bytes = collected
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, WorkspaceEntryKind::File))
        .fold(0u64, |bytes, entry| bytes.saturating_add(entry.size));
    let result = (|| -> Result<(), String> {
        ensure_not_cancelled(reporter)?;
        let output = std::fs::File::create(destination)
            .map_err(|error| format!("cannot create export: {error}"))?;
        let mut zip = zip::ZipWriter::new(output);
        let database_size = std::fs::metadata(database)
            .map_err(|error| error.to_string())?
            .len();
        zip.start_file(
            DATABASE_PATH,
            zip_options(None, database_size > u32::MAX as u64),
        )
        .map_err(|error| error.to_string())?;
        let mut database_file = std::fs::File::open(database).map_err(|error| error.to_string())?;
        std::io::copy(&mut database_file, &mut zip).map_err(|error| error.to_string())?;

        let mut workspace_files = 0u64;
        let mut workspace_bytes = 0u64;
        if let Some(reporter) = reporter {
            reporter.report("writing", 0, Some(total_files), 0, Some(total_bytes), None);
        }
        for entry in &collected.entries {
            ensure_not_cancelled(reporter)?;
            let archive_path = format!("{WORKSPACE_PREFIX}/{}", entry.archive_path);
            match entry.kind {
                WorkspaceEntryKind::Directory => {
                    zip.add_directory(
                        format!("{archive_path}/"),
                        zip_options(entry.mode.or(Some(0o755)), false),
                    )
                    .map_err(|error| error.to_string())?;
                }
                WorkspaceEntryKind::File => {
                    zip.start_file(
                        archive_path,
                        zip_options(entry.mode, entry.size > u32::MAX as u64),
                    )
                    .map_err(|error| error.to_string())?;
                    let mut source = std::fs::File::open(&entry.source).map_err(|error| {
                        format!("cannot read {}: {error}", entry.source.display())
                    })?;
                    let copied = copy_with_progress(
                        &mut source,
                        &mut zip,
                        reporter,
                        "writing",
                        &entry.archive_path,
                        workspace_files,
                        total_files,
                        workspace_bytes,
                        total_bytes,
                    )
                    .map_err(|error| {
                        format!("cannot archive {}: {error}", entry.source.display())
                    })?;
                    workspace_files += 1;
                    workspace_bytes = workspace_bytes.saturating_add(copied);
                    if let Some(reporter) = reporter {
                        reporter.report(
                            "writing",
                            workspace_files,
                            Some(total_files),
                            workspace_bytes,
                            Some(total_bytes),
                            Some(&entry.archive_path),
                        );
                    }
                }
            }
        }

        let manifest = project_manifest(
            project,
            stats,
            workspace_files,
            workspace_bytes,
            collected.skipped_paths,
        );
        let manifest_bytes =
            serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
        zip.start_file(MANIFEST_PATH, zip_options(None, false))
            .map_err(|error| error.to_string())?;
        zip.write_all(&manifest_bytes)
            .map_err(|error| error.to_string())?;
        zip.finish().map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(destination);
    }
    result
}

fn read_manifest(archive_path: &Path) -> Result<ProjectArchiveManifest, String> {
    let input = std::fs::File::open(archive_path)
        .map_err(|error| format!("cannot open project archive: {error}"))?;
    let mut zip = zip::ZipArchive::new(input)
        .map_err(|error| format!("not a valid project archive: {error}"))?;
    let mut manifest_file = zip
        .by_name(MANIFEST_PATH)
        .map_err(|_| "project archive has no manifest.json".to_string())?;
    if manifest_file.size() > MAX_MANIFEST_BYTES {
        return Err("project archive manifest is too large".into());
    }
    let mut bytes = Vec::with_capacity(manifest_file.size() as usize);
    manifest_file
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read project archive manifest: {error}"))?;
    parse_manifest(&bytes)
}

/// Stage a complete, uncompressed transfer package. Never overwrite a user's
/// directory, and keep staging outside the source workspace to avoid recursion.
fn stage_project_directory(
    destination: &Path,
    database: &Path,
    workspace: &Path,
    project: ArchivedProject,
    stats: &wisp_store::ProjectTransferStats,
    reporter: Option<&TransferReporter>,
) -> Result<(TempDir, ProjectArchiveManifest), String> {
    let parent = destination
        .parent()
        .ok_or("export directory has no parent")?;
    let parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
    let workspace = std::fs::canonicalize(workspace).map_err(|error| error.to_string())?;
    if parent.starts_with(&workspace) {
        return Err("Choose an export destination outside the project workspace.".into());
    }
    if destination.exists() {
        return Err("project export directory already exists".into());
    }
    let staging_path = parent.join(format!(".wisp-export-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&staging_path).map_err(|error| error.to_string())?;
    let staging = TempDir(staging_path);
    std::fs::create_dir(staging.0.join("metadata")).map_err(|error| error.to_string())?;
    std::fs::create_dir(staging.0.join(WORKSPACE_PREFIX)).map_err(|error| error.to_string())?;
    std::fs::copy(database, staging.0.join(DATABASE_PATH)).map_err(|error| error.to_string())?;
    if let Some(reporter) = reporter {
        reporter.report("scanning", 0, None, 0, None, None);
    }
    let collected = collect_workspace(&workspace, &staging.0)?;
    ensure_not_cancelled(reporter)?;
    let total_files = collected
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, WorkspaceEntryKind::File))
        .count() as u64;
    let total_bytes = collected.entries.iter().map(|entry| entry.size).sum();
    let mut files = 0;
    let mut bytes = 0;
    for entry in &collected.entries {
        ensure_not_cancelled(reporter)?;
        let target = staging.0.join(WORKSPACE_PREFIX).join(&entry.archive_path);
        match entry.kind {
            WorkspaceEntryKind::Directory => {
                std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            }
            WorkspaceEntryKind::File => {
                let mut input =
                    std::fs::File::open(&entry.source).map_err(|error| error.to_string())?;
                let mut output =
                    std::fs::File::create(&target).map_err(|error| error.to_string())?;
                bytes += copy_with_progress(
                    &mut input,
                    &mut output,
                    reporter,
                    "copying",
                    &entry.archive_path,
                    files,
                    total_files,
                    bytes,
                    total_bytes,
                )
                .map_err(|error| format!("cannot export {}: {error}", entry.source.display()))?;
                files += 1;
                if let Some(reporter) = reporter {
                    reporter.report(
                        "copying",
                        files,
                        Some(total_files),
                        bytes,
                        Some(total_bytes),
                        Some(&entry.archive_path),
                    );
                }
            }
        }
    }
    // Apply modes after writing all children, so read-only source directories
    // do not prevent their own contents from being exported on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for entry in collected.entries.iter().rev() {
            if let Some(mode) = entry.mode {
                std::fs::set_permissions(
                    staging.0.join(WORKSPACE_PREFIX).join(&entry.archive_path),
                    std::fs::Permissions::from_mode(mode & 0o777),
                )
                .map_err(|error| error.to_string())?;
            }
        }
    }
    let manifest = project_manifest(project, stats, files, bytes, collected.skipped_paths);
    std::fs::write(
        staging.0.join(MANIFEST_PATH),
        serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    if let Some(reporter) = reporter {
        reporter.report("validating", 0, None, 0, None, None);
    }
    let (manifest, exported) =
        read_project_directory(&staging.0).map_err(package_verification_error)?;
    if exported
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, WorkspaceEntryKind::File))
        .count() as u64
        != files
        || exported.entries.iter().map(|entry| entry.size).sum::<u64>() != bytes
    {
        return Err(package_verification_error(
            "project export directory does not match its manifest".into(),
        ));
    }
    Ok((staging, manifest))
}

fn require_package_path(path: &Path, directory: bool) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| "project_folder_invalid: Select an exported project folder containing manifest.json, metadata/project.sqlite and workspace.".to_string())?;
    if metadata.file_type().is_symlink()
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err("project_folder_invalid: Project package paths must be regular files and directories, not links.".into());
    }
    Ok(())
}

fn read_project_directory(
    package: &Path,
) -> Result<(ProjectArchiveManifest, CollectedWorkspace), String> {
    require_package_path(package, true)?;
    require_package_path(&package.join(MANIFEST_PATH), false)?;
    require_package_path(&package.join("metadata"), true)?;
    require_package_path(&package.join(DATABASE_PATH), false)?;
    require_package_path(&package.join(WORKSPACE_PREFIX), true)?;
    let input =
        std::fs::File::open(package.join(MANIFEST_PATH)).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    input
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let manifest = parse_manifest(&bytes)?;
    let workspace = collect_workspace(&package.join(WORKSPACE_PREFIX), &package.join("metadata"))?;
    if !workspace.skipped_paths.is_empty() {
        return Err(
            "project_folder_invalid: Project workspace contains links or unsupported file types."
                .into(),
        );
    }
    // File totals describe the export snapshot. A folder's workspace is editable
    // after import; its current files need not match those historical totals.
    Ok((manifest, workspace))
}

/// Register a native-picker selection in place through the same validation as
/// WebView imports. No data synchronization and no window-owned file dialog.
pub(crate) async fn import_project_folder(
    store: &wisp_store::Store,
    app_data: &Path,
    package: &Path,
) -> Result<String, String> {
    import_project_directory(store, app_data, package, None).await
}

async fn import_project_directory(
    store: &wisp_store::Store,
    app_data: &Path,
    package: &Path,
    reporter: Option<&TransferReporter>,
) -> Result<String, String> {
    // An exported package may have been opened and edited in place. Its live
    // workspace database takes precedence over the original export snapshot.
    let has_live_storage = |root: &Path| {
        root.join(wisp_store::PROJECT_METADATA).exists()
            || root.join(wisp_store::PROJECT_DATABASE).exists()
            || root.join(".wisp/storage-migration.json").exists()
    };
    let live_workspace = if has_live_storage(package) {
        Some(package.to_path_buf())
    } else if has_live_storage(&package.join(WORKSPACE_PREFIX)) {
        Some(package.join(WORKSPACE_PREFIX))
    } else {
        None
    };
    if let Some(workspace) = live_workspace {
        return store
            .register_project_folder(&workspace)
            .await
            .map_err(|error| {
                // A cloud folder that is still downloading or holds two
                // devices' versions is not damaged; say what to wait for.
                let message = format!("{error:#}");
                if message.starts_with(wisp_store::FOLDER_WAITING)
                    || message.starts_with("Sync conflict")
                {
                    message
                } else {
                    format!("project_folder_metadata_invalid: {message}")
                }
            });
    }
    std::fs::create_dir_all(app_data).map_err(|error| error.to_string())?;
    let database =
        TempFile(app_data.join(format!("project-import-{}.sqlite", uuid::Uuid::new_v4())));
    let package = package.to_path_buf();
    let database_copy = database.0.clone();
    let (manifest, workspace) = tokio::task::spawn_blocking(move || {
        let (manifest, _) = read_project_directory(&package)?;
        let workspace = dunce::canonicalize(package.join(WORKSPACE_PREFIX))
            .map_err(|error| error.to_string())?;
        // Attach a disposable copy: SQLite must never create sidecars or modify
        // metadata in the user-selected package, including on failed imports.
        std::fs::copy(package.join(DATABASE_PATH), database_copy)
            .map_err(|error| error.to_string())?;
        Ok::<_, String>((manifest, workspace))
    })
    .await
    .map_err(|error| error.to_string())??;
    if store
        .get_project(&manifest.project.id)
        .await
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err("This project is already present on this device.".into());
    }
    if let Some(reporter) = reporter {
        reporter.set_project_id(manifest.project.id.clone());
        reporter.report("registering", 0, None, 0, None, None);
    }
    store
        .import_project_database(&database.0, &manifest.project.id, &workspace)
        .await
        .map_err(|error| format!("project_folder_metadata_invalid: {error:#}"))?;
    Ok(manifest.project.id)
}

fn parse_manifest(bytes: &[u8]) -> Result<ProjectArchiveManifest, String> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("project archive manifest is too large".into());
    }
    let manifest: ProjectArchiveManifest = serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid project archive manifest: {error}"))?;
    if manifest.archive_kind != ARCHIVE_KIND || manifest.archive_version != ARCHIVE_VERSION {
        return Err(format!(
            "unsupported project archive format (kind {}, version {})",
            manifest.archive_kind, manifest.archive_version
        ));
    }
    if manifest.project.id.trim().is_empty() || manifest.project.name.trim().is_empty() {
        return Err("project archive manifest is missing project identity".into());
    }
    Ok(manifest)
}

/// Reopen a newly written archive and consume every entry before publishing it.
/// This catches a ZIP that was successfully closed but whose final directory or
/// payload does not agree with its manifest, without exposing it at the
/// user-selected filename first.
fn verify_project_archive(
    archive_path: &Path,
    manifest: &ProjectArchiveManifest,
    extracted_database: &Path,
    reporter: Option<&TransferReporter>,
) -> Result<(), String> {
    let input = std::fs::File::open(archive_path).map_err(|error| error.to_string())?;
    let mut zip = zip::ZipArchive::new(input)
        .map_err(|error| format!("not a valid project archive: {error}"))?;
    let mut seen = HashSet::<PathBuf>::new();
    let mut manifest_found = false;
    let mut database_found = false;
    let mut workspace_files = 0u64;
    let mut workspace_bytes = 0u64;
    let total_files = manifest.contents.workspace_files;
    let total_bytes = manifest.contents.workspace_bytes;

    if let Some(reporter) = reporter {
        reporter.report(
            "validating",
            0,
            Some(total_files),
            0,
            Some(total_bytes),
            None,
        );
    }

    for index in 0..zip.len() {
        ensure_not_cancelled(reporter)?;
        let mut file = zip.by_index(index).map_err(|error| error.to_string())?;
        let name = file.name().to_string();
        if name.contains('\\') {
            return Err("project archive contains a non-portable entry name".into());
        }
        if name == MANIFEST_PATH {
            if manifest_found || file.is_dir() || is_symlink_mode(file.unix_mode()) {
                return Err("project archive has an invalid manifest entry".into());
            }
            manifest_found = true;
            std::io::copy(&mut file, &mut std::io::sink()).map_err(|error| error.to_string())?;
            continue;
        }
        if name == DATABASE_PATH {
            if database_found || file.is_dir() || is_symlink_mode(file.unix_mode()) {
                return Err("project archive has invalid metadata".into());
            }
            database_found = true;
            let mut output =
                std::fs::File::create(extracted_database).map_err(|error| error.to_string())?;
            std::io::copy(&mut file, &mut output).map_err(|error| error.to_string())?;
            continue;
        }

        let enclosed = file
            .enclosed_name()
            .ok_or_else(|| "project archive contains an unsafe path".to_string())?;
        let relative = enclosed
            .strip_prefix(WORKSPACE_PREFIX)
            .map_err(|_| format!("unexpected project archive entry: {name}"))?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if !seen.insert(relative.to_path_buf()) || is_symlink_mode(file.unix_mode()) {
            return Err("project archive contains a duplicate or linked workspace path".into());
        }
        if relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err("project archive contains an unsafe workspace path".into());
        }
        if file.is_dir() {
            continue;
        }
        let relative_display = relative.to_string_lossy();
        let mut sink = std::io::sink();
        let copied = copy_with_progress(
            &mut file,
            &mut sink,
            reporter,
            "validating",
            &relative_display,
            workspace_files,
            total_files,
            workspace_bytes,
            total_bytes,
        )
        .map_err(|error| error.to_string())?;
        workspace_files += 1;
        workspace_bytes = workspace_bytes.saturating_add(copied);
        if let Some(reporter) = reporter {
            reporter.report(
                "validating",
                workspace_files,
                Some(total_files),
                workspace_bytes,
                Some(total_bytes),
                Some(&relative_display),
            );
        }
    }
    if !manifest_found || !database_found {
        return Err("project archive is missing its manifest or metadata database".into());
    }
    if workspace_files != total_files || workspace_bytes != total_bytes {
        return Err("project archive workspace is incomplete or inconsistent".into());
    }
    Ok(())
}

fn is_symlink_mode(mode: Option<u32>) -> bool {
    mode.is_some_and(|mode| mode & 0o170000 == 0o120000)
}

fn extract_project_archive(
    archive_path: &Path,
    staging_workspace: &Path,
    database_path: &Path,
    manifest: &ProjectArchiveManifest,
    reporter: Option<&TransferReporter>,
) -> Result<(), String> {
    let input = std::fs::File::open(archive_path).map_err(|error| error.to_string())?;
    let mut zip = zip::ZipArchive::new(input)
        .map_err(|error| format!("not a valid project archive: {error}"))?;
    let mut seen = HashSet::<PathBuf>::new();
    let mut manifest_found = false;
    let mut database_found = false;
    let mut workspace_files = 0u64;
    let mut workspace_bytes = 0u64;
    let total_files = manifest.contents.workspace_files;
    let total_bytes = manifest.contents.workspace_bytes;
    if let Some(reporter) = reporter {
        reporter.report(
            "extracting",
            0,
            Some(total_files),
            0,
            Some(total_bytes),
            None,
        );
    }
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(|error| error.to_string())?;
        let name = file.name().to_string();
        if name.contains('\\') {
            return Err("project archive contains a non-portable entry name".into());
        }
        if name == MANIFEST_PATH {
            if manifest_found || file.is_dir() || is_symlink_mode(file.unix_mode()) {
                return Err("project archive has an invalid manifest entry".into());
            }
            manifest_found = true;
            continue;
        }
        if name == DATABASE_PATH {
            if database_found || file.is_dir() || is_symlink_mode(file.unix_mode()) {
                return Err("project archive has invalid metadata".into());
            }
            database_found = true;
            let mut output = std::fs::File::create(database_path)
                .map_err(|error| format!("cannot stage project metadata: {error}"))?;
            std::io::copy(&mut file, &mut output).map_err(|error| error.to_string())?;
            continue;
        }
        let enclosed = file
            .enclosed_name()
            .ok_or_else(|| "project archive contains an unsafe path".to_string())?;
        let relative = enclosed
            .strip_prefix(WORKSPACE_PREFIX)
            .map_err(|_| format!("unexpected project archive entry: {name}"))?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if !seen.insert(relative.to_path_buf()) || is_symlink_mode(file.unix_mode()) {
            return Err("project archive contains a duplicate or linked workspace path".into());
        }
        if relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err("project archive contains an unsafe workspace path".into());
        }
        let destination = staging_workspace.join(relative);
        if file.is_dir() {
            std::fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut output = std::fs::File::create(&destination)
            .map_err(|error| format!("cannot extract {}: {error}", destination.display()))?;
        let relative_display = relative.to_string_lossy();
        let copied = copy_with_progress(
            &mut file,
            &mut output,
            reporter,
            "extracting",
            &relative_display,
            workspace_files,
            total_files,
            workspace_bytes,
            total_bytes,
        )
        .map_err(|error| error.to_string())?;
        workspace_files += 1;
        workspace_bytes = workspace_bytes.saturating_add(copied);
        if let Some(reporter) = reporter {
            reporter.report(
                "extracting",
                workspace_files,
                Some(total_files),
                workspace_bytes,
                Some(total_bytes),
                Some(&relative_display),
            );
        }
        #[cfg(unix)]
        if let Some(mode) = file.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(mode & 0o777))
                .map_err(|error| error.to_string())?;
        }
    }
    if !manifest_found || !database_found {
        return Err("project archive is missing its manifest or metadata database".into());
    }
    if workspace_files != manifest.contents.workspace_files
        || workspace_bytes != manifest.contents.workspace_bytes
    {
        return Err("project archive workspace is incomplete or inconsistent".into());
    }
    Ok(())
}

fn temporary_archive_path(destination: &Path) -> Result<PathBuf, String> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let filename = destination
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "the export destination must include a file name".to_string())?;
    Ok(parent.join(format!(".{filename}.{}.partial", uuid::Uuid::new_v4())))
}

/// Publish a completed archive only after it has passed verification. If a
/// previous archive exists, keep it as a short-lived backup until the rename
/// succeeds so a failed publish cannot replace a known-good export.
fn publish_archive(temporary: &Path, destination: &Path) -> Result<(), String> {
    if !destination.exists() {
        return std::fs::rename(temporary, destination)
            .map_err(|error| format!("cannot publish project archive: {error}"));
    }

    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let filename = destination
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "the export destination must include a file name".to_string())?;
    let backup = parent.join(format!(".{filename}.{}.backup", uuid::Uuid::new_v4()));
    std::fs::rename(destination, &backup).map_err(|error| {
        format!("cannot prepare existing project archive for replacement: {error}")
    })?;
    if let Err(error) = std::fs::rename(temporary, destination) {
        let _ = std::fs::rename(&backup, destination);
        return Err(format!("cannot publish project archive: {error}"));
    }
    let _ = std::fs::remove_file(backup);
    Ok(())
}

pub(super) fn unique_destination(parent: &Path, name: &str) -> Result<PathBuf, String> {
    if !parent.is_dir() {
        return Err("the selected import destination is not a directory".into());
    }
    let base = directory_component(name);
    for suffix in 0..1000 {
        let candidate = if suffix == 0 {
            parent.join(&base)
        } else {
            parent.join(format!("{base}-{}", suffix + 1))
        };
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("could not choose an unused project directory".into())
}

async fn pick_archive(app: &AppHandle) -> Result<Option<PathBuf>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("Wisp project", &["zip"])
        .pick_file(move |path| {
            let _ = sender.send(path);
        });
    receiver
        .await
        .map_err(|error| error.to_string())?
        .map(|path| path.into_path().map_err(|error| error.to_string()))
        .transpose()
}

pub(super) async fn pick_import_parent(app: &AppHandle) -> Result<Option<PathBuf>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |path| {
        let _ = sender.send(path);
    });
    receiver
        .await
        .map_err(|error| error.to_string())?
        .map(|path| path.into_path().map_err(|error| error.to_string()))
        .transpose()
}

#[tauri::command]
pub(super) async fn export_project(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WorkspaceSurface,
    id: String,
    directory: Option<bool>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let _project_activity = begin_project_export(&state, &id).await?;
    let (name, _, _) = state
        .store
        .get_project_meta(&id)
        .await
        .map_err(wisp_store::project_export_source_error)?
        .ok_or("Project not found")?;
    let cancel = ExportCancelRegistration::register(&id);
    let reporter = TransferReporter::new(app.clone(), &window, "export", Some(id.clone()))
        .with_cancel(cancel.flag.clone());
    reporter.report("selecting_export_destination", 0, None, 0, None, None);
    let directory = directory.unwrap_or(false);
    let destination = if directory {
        pick_import_parent(&app)
            .await?
            .map(|parent| unique_destination(&parent, &name))
            .transpose()?
    } else {
        let default_name = format!("wisp-project-{}.zip", archive_component(&name));
        let (sender, receiver) = tokio::sync::oneshot::channel();
        app.dialog()
            .file()
            .add_filter("Wisp project", &["zip"])
            .set_file_name(&default_name)
            .save_file(move |path| {
                let _ = sender.send(path);
            });
        receiver
            .await
            .map_err(|error| error.to_string())?
            .map(|path| path.into_path().map_err(|error| error.to_string()))
            .transpose()?
    };
    let Some(destination) = destination else {
        return Ok(None);
    };

    let cancelled = reporter.clone();
    match export_project_contents(
        &state.store,
        &state.app_data,
        &id,
        &destination,
        directory,
        Some(reporter),
    )
    .await
    {
        Ok(()) => Ok(Some(destination.to_string_lossy().into_owned())),
        // A cancelled export ends like a dismissed save dialog: nothing written.
        Err(_) if cancelled.is_cancelled() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Stop the project's export at its next checkpoint. Returns false when no
/// export of that project is running. Once the package is being published the
/// export completes regardless.
#[tauri::command]
pub(super) fn cancel_project_export(id: String) -> bool {
    request_export_cancel(&id)
}

async fn begin_project_export(
    state: &AppState,
    id: &str,
) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>, String> {
    exploration_commands::reject_private_exploration_project_mutation(
        &state.store,
        id,
        "Project export",
    )
    .await?;
    let guard = state.begin_project_exclusive_activity(id)?;
    let running_frames = state.running_turns.lock().await.clone();
    ensure_project_export_idle(&state.store, id, &running_frames).await?;
    Ok(guard)
}

async fn ensure_project_export_idle(
    store: &wisp_store::Store,
    id: &str,
    running_frames: &HashSet<String>,
) -> Result<(), String> {
    for frame_id in running_frames {
        if store
            .frame_project_id(frame_id)
            .await
            .map_err(wisp_store::project_export_source_error)?
            .as_deref()
            == Some(id)
        {
            return Err(
                "Wait for running sessions to finish before exporting this project.".into(),
            );
        }
    }
    if store
        .list_active_runs()
        .await
        .map_err(wisp_store::project_export_source_error)?
        .iter()
        .any(|run| run.project_id == id)
    {
        return Err("Wait for running jobs to finish before exporting this project.".into());
    }
    Ok(())
}

/// Native export keeps the same project lock and active-run checks as WebView.
/// Destination was chosen by the caller's system picker; no window is selected.
pub(crate) async fn export_project_to(
    state: &AppState,
    id: &str,
    destination: &Path,
    directory: bool,
) -> Result<(), String> {
    if !destination.is_absolute() {
        return Err("Choose an absolute export destination".into());
    }
    let _project_activity = begin_project_export(state, id).await?;
    export_project_contents(
        &state.store,
        &state.app_data,
        id,
        destination,
        directory,
        None,
    )
    .await
}

async fn export_project_contents(
    store: &wisp_store::Store,
    app_data: &Path,
    id: &str,
    destination: &Path,
    directory: bool,
    reporter: Option<TransferReporter>,
) -> Result<(), String> {
    let (name, description, workspace_dir) = store
        .get_project_meta(id)
        .await
        .map_err(wisp_store::project_export_source_error)?
        .ok_or("Project not found")?;
    if let Some(progress) = &reporter {
        progress.report("preparing", 0, None, 0, None, None);
    }
    std::fs::create_dir_all(app_data).map_err(|error| error.to_string())?;
    let database =
        TempFile(app_data.join(format!("project-export-{}.sqlite", uuid::Uuid::new_v4())));
    let stats = store
        .export_project_database_for_package(id, &database.0)
        .await
        .map_err(|error| format!("{error:#}"))?;
    ensure_not_cancelled(reporter.as_ref())?;
    let workspace = PathBuf::from(workspace_dir);
    let project = ArchivedProject {
        id: id.to_owned(),
        name,
        description,
    };
    publish_project_package(
        database,
        workspace,
        project,
        stats,
        destination,
        directory,
        reporter,
    )
    .await
}

enum StagedPackage {
    Directory(TempDir),
    Zip {
        archive: TempFile,
        database: TempFile,
    },
}

fn package_verification_error(detail: String) -> String {
    format!("Export package verification failed. Keep the source project and retry the export.\n{detail}")
}

async fn publish_project_package(
    database: TempFile,
    workspace: PathBuf,
    project: ArchivedProject,
    stats: wisp_store::ProjectTransferStats,
    destination: &Path,
    directory: bool,
    reporter: Option<TransferReporter>,
) -> Result<(), String> {
    let project_id = project.id.clone();
    let output = destination.to_path_buf();
    let progress = reporter.clone();
    let (staged, manifest) = tokio::task::spawn_blocking(move || -> Result<_, String> {
        if directory {
            let (dir, manifest) = stage_project_directory(
                &output,
                &database.0,
                &workspace,
                project,
                &stats,
                progress.as_ref(),
            )?;
            Ok((StagedPackage::Directory(dir), manifest))
        } else {
            let archive = TempFile(temporary_archive_path(&output)?);
            write_project_archive(
                &archive.0,
                &database.0,
                &workspace,
                &output,
                project,
                &stats,
                progress.as_ref(),
            )?;
            let manifest = read_manifest(&archive.0).map_err(package_verification_error)?;
            // Reuse the private snapshot path for the bytes actually read from the ZIP.
            verify_project_archive(&archive.0, &manifest, &database.0, progress.as_ref())
                .map_err(package_verification_error)?;
            Ok((StagedPackage::Zip { archive, database }, manifest))
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    let packaged_database = match &staged {
        StagedPackage::Directory(dir) => dir.0.join(DATABASE_PATH),
        StagedPackage::Zip { database, .. } => database.0.clone(),
    };
    if manifest.project.id != project_id {
        return Err(package_verification_error(
            "Unexpected project ID in manifest".into(),
        ));
    }
    wisp_store::verify_exported_project_database(
        &packaged_database,
        &project_id,
        &manifest.contents.records,
    )
    .await
    .map_err(|error| package_verification_error(format!("{error:#}")))?;
    // Last checkpoint: after this the package replaces the destination.
    ensure_not_cancelled(reporter.as_ref())?;
    if let Some(progress) = &reporter {
        progress.report("publishing", 0, None, 0, None, None);
    }
    match staged {
        StagedPackage::Directory(dir) => {
            if destination.exists() {
                return Err("project export directory already exists".into());
            }
            std::fs::rename(&dir.0, destination)
                .map_err(|error| format!("cannot publish project directory: {error}"))?;
        }
        StagedPackage::Zip { archive, .. } => publish_archive(&archive.0, destination)?,
    }
    if let Some(progress) = &reporter {
        progress.report("complete", 0, None, 0, None, None);
    }
    Ok(())
}

#[tauri::command]
pub(super) async fn import_project(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WorkspaceSurface,
    directory: Option<bool>,
) -> Result<Option<ProjectSummary>, String> {
    let scope = exploration_commands::active_frame_scope(&state, window.label()).await?;
    if matches!(scope, wisp_store::StateScope::Exploration { .. }) {
        return Err(
            "exploration_project_mutation_blocked: Project import is unavailable inside an active exploration."
                .into(),
        );
    }
    let reporter = TransferReporter::new(app.clone(), &window, "import", None);
    if directory.unwrap_or(false) {
        reporter.report("selecting_project_folder", 0, None, 0, None, None);
        let Some(package) = pick_import_parent(&app).await? else {
            return Ok(None);
        };
        reporter.report("reading", 0, None, 0, None, None);
        let id = import_project_directory(&state.store, &state.app_data, &package, Some(&reporter))
            .await?;
        let summary = build_project_summary(&state, &id).await;
        reporter.report("complete", 0, None, 0, None, None);
        return Ok(Some(summary));
    }
    reporter.report("selecting_archive", 0, None, 0, None, None);
    let Some(archive_path) = pick_archive(&app).await? else {
        return Ok(None);
    };
    reporter.report("reading", 0, None, 0, None, None);
    let archive_for_manifest = archive_path.clone();
    let manifest = tokio::task::spawn_blocking(move || read_manifest(&archive_for_manifest))
        .await
        .map_err(|error| error.to_string())??;
    reporter.set_project_id(manifest.project.id.clone());
    if state
        .store
        .get_project(&manifest.project.id)
        .await
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err("This project is already present on this device.".into());
    }
    reporter.report("selecting_import_destination", 0, None, 0, None, None);
    let Some(parent) = pick_import_parent(&app).await? else {
        return Ok(None);
    };
    let id = import_archived_project_with_reporter(
        &state.store,
        &state.app_data,
        &archive_path,
        &parent,
        Some(&reporter),
    )
    .await?;
    let summary = build_project_summary(&state, &id).await;
    reporter.report("complete", 0, None, 0, None, None);
    Ok(Some(summary))
}

/// Place an archive into `parent` and register it. No file dialog and no
/// WebView window.
pub(crate) async fn import_archived_project(
    store: &wisp_store::Store,
    app_data: &Path,
    archive_path: &Path,
    parent: &Path,
) -> Result<String, String> {
    import_archived_project_with_reporter(store, app_data, archive_path, parent, None).await
}

async fn import_archived_project_with_reporter(
    store: &wisp_store::Store,
    app_data: &Path,
    archive_path: &Path,
    parent: &Path,
    reporter: Option<&TransferReporter>,
) -> Result<String, String> {
    let manifest = read_manifest(archive_path)?;
    if store
        .get_project(&manifest.project.id)
        .await
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err("This project is already present on this device.".into());
    }
    let destination = unique_destination(parent, &manifest.project.name)?;
    let staging = TempDir(parent.join(format!(".wisp-import-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&staging.0)
        .map_err(|error| format!("cannot create import staging directory: {error}"))?;
    std::fs::create_dir_all(app_data).map_err(|error| error.to_string())?;
    let database =
        TempFile(app_data.join(format!("project-import-{}.sqlite", uuid::Uuid::new_v4())));
    let archive_for_extract = archive_path.to_path_buf();
    let staging_for_extract = staging.0.clone();
    let database_for_extract = database.0.clone();
    let manifest_for_extract = manifest.clone();
    let reporter_for_extract = reporter.cloned();
    tokio::task::spawn_blocking(move || {
        extract_project_archive(
            &archive_for_extract,
            &staging_for_extract,
            &database_for_extract,
            &manifest_for_extract,
            reporter_for_extract.as_ref(),
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    if let Some(reporter) = reporter {
        reporter.report("registering", 0, None, 0, None, None);
    }
    let staging_path = staging.0.clone();
    if let Err(error) = std::fs::rename(&staging_path, &destination) {
        return Err(format!("cannot place imported project: {error}"));
    }
    // The staging guard would otherwise delete the moved directory's old path.
    std::mem::forget(staging);
    if let Err(error) = workspace_manifest::init_workspace_layout(
        &destination,
        &manifest.project.id,
        &manifest.project.name,
    ) {
        let _ = std::fs::remove_dir_all(&destination);
        return Err(error);
    }
    if let Err(error) = store
        .import_project_database(&database.0, &manifest.project.id, &destination)
        .await
    {
        let _ = std::fs::remove_dir_all(&destination);
        return Err(error.to_string());
    }
    Ok(manifest.project.id)
}

#[cfg(test)]
pub(crate) async fn export_project_archive(
    store: &wisp_store::Store,
    app_data: &Path,
    project_id: &str,
    destination: &Path,
) -> Result<(), String> {
    export_project_contents(store, app_data, project_id, destination, false, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_request_reaches_only_the_running_export_of_that_project() {
        let project = format!("cancel-{}", uuid::Uuid::new_v4());
        assert!(!request_export_cancel(&project));
        let registration = ExportCancelRegistration::register(&project);
        assert!(!request_export_cancel(&format!("{project}-other")));
        assert!(!registration.flag.load(Ordering::SeqCst));
        assert!(request_export_cancel(&project));
        assert!(registration.flag.load(Ordering::SeqCst));
        drop(registration);
        assert!(!request_export_cancel(&project));
    }

    #[test]
    fn cancelled_reporter_stops_copying_and_emits_nothing_more() {
        let emitted = Arc::new(Mutex::new(0usize));
        let counter = emitted.clone();
        let reporter = TransferReporter::with_sink(
            Arc::new(move |_| *counter.lock().unwrap() += 1),
            "export",
            Some("project-1".into()),
        );
        reporter.cancel.store(true, Ordering::SeqCst);
        reporter.report("writing", 0, Some(1), 0, Some(1), None);
        assert_eq!(*emitted.lock().unwrap(), 0);
        let mut output = Vec::new();
        let error = copy_with_progress(
            &mut &b"payload"[..],
            &mut output,
            Some(&reporter),
            "writing",
            "data.txt",
            0,
            1,
            0,
            7,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        assert!(output.is_empty());
    }

    #[tokio::test]
    async fn cancelled_export_leaves_no_package_and_keeps_the_destination() {
        let base = tempfile::tempdir().unwrap();
        let workspace = base.path().join("workspace");
        std::fs::create_dir_all(workspace.join("data")).unwrap();
        for index in 0..3 {
            std::fs::write(workspace.join(format!("data/{index}.txt")), b"payload").unwrap();
        }
        for directory in [false, true] {
            let database = TempFile(base.path().join("snapshot.sqlite"));
            std::fs::write(&database.0, b"snapshot").unwrap();
            let destination = base
                .path()
                .join(if directory { "folder" } else { "project.zip" });
            if !directory {
                std::fs::write(&destination, b"previous export").unwrap();
            }
            // Cancel as soon as workspace files start to be packaged, the way
            // the card's Cancel button would during a long copy.
            let cancel = Arc::new(AtomicBool::new(false));
            let trigger = cancel.clone();
            let stages = Arc::new(Mutex::new(Vec::<&'static str>::new()));
            let seen = stages.clone();
            let reporter = TransferReporter::with_sink(
                Arc::new(move |progress: ProjectTransferProgress| {
                    seen.lock().unwrap().push(progress.stage);
                    if matches!(progress.stage, "writing" | "copying") {
                        trigger.store(true, Ordering::SeqCst);
                    }
                }),
                "export",
                Some("project-1".into()),
            )
            .with_cancel(cancel);
            let error = publish_project_package(
                database,
                workspace.clone(),
                sample_manifest().project,
                wisp_store::ProjectTransferStats::default(),
                &destination,
                directory,
                Some(reporter.clone()),
            )
            .await
            .unwrap_err();
            assert!(reporter.is_cancelled());
            assert!(error.contains(EXPORT_CANCELLED), "{error}");
            let stages = stages.lock().unwrap();
            assert!(
                !stages
                    .iter()
                    .any(|stage| matches!(*stage, "validating" | "publishing" | "complete")),
                "{stages:?}"
            );
            if directory {
                assert!(!destination.exists());
            } else {
                assert_eq!(std::fs::read(&destination).unwrap(), b"previous export");
            }
            assert!(!std::fs::read_dir(base.path()).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with('.')
            }));
        }
    }

    #[tokio::test]
    async fn damaged_packaged_database_never_reaches_the_destination() {
        let base = tempfile::tempdir().unwrap();
        let workspace = base.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        for directory in [false, true] {
            let database = TempFile(base.path().join("snapshot.sqlite"));
            std::fs::write(&database.0, b"damaged SQLite payload").unwrap();
            let destination = base
                .path()
                .join(if directory { "folder" } else { "project.zip" });
            if !directory {
                std::fs::write(&destination, b"previous export").unwrap();
            }
            let error = publish_project_package(
                database,
                workspace.clone(),
                sample_manifest().project,
                wisp_store::ProjectTransferStats::default(),
                &destination,
                directory,
                None,
            )
            .await
            .unwrap_err();
            assert!(
                error.starts_with("Export package verification failed."),
                "{error}"
            );
            if directory {
                assert!(!destination.exists());
            } else {
                assert_eq!(std::fs::read(&destination).unwrap(), b"previous export");
            }
            assert!(!std::fs::read_dir(base.path()).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with('.')
            }));
        }
    }

    #[tokio::test]
    async fn shared_export_preserves_records_in_both_formats_and_rejects_bad_destinations() {
        let base = tempfile::tempdir().unwrap();
        let _package = directory_fixture(base.path()).await;
        let source = wisp_store::Store::open(&base.path().join("source.sqlite"))
            .await
            .unwrap();
        for directory in [false, true] {
            let destination = base.path().join(if directory {
                "native-directory"
            } else {
                "native.zip"
            });
            export_project_contents(
                &source,
                base.path(),
                "project",
                &destination,
                directory,
                None,
            )
            .await
            .unwrap();
            let target = wisp_store::Store::open_application(&base.path().join(if directory {
                "directory.sqlite"
            } else {
                "zip.sqlite"
            }))
            .await
            .unwrap();
            let imported = if directory {
                import_project_directory(&target, base.path(), &destination, None)
                    .await
                    .unwrap()
            } else {
                import_archived_project(&target, base.path(), &destination, base.path())
                    .await
                    .unwrap()
            };
            assert_eq!(imported, "project");
            assert_eq!(target.list_sessions(&imported).await.unwrap().len(), 3);
            let workspace =
                PathBuf::from(target.get_project_meta(&imported).await.unwrap().unwrap().2);
            assert_eq!(
                std::fs::read(workspace.join(".wisp/artifacts/plot.txt")).unwrap(),
                b"figure"
            );
        }
        let occupied = base.path().join("occupied");
        std::fs::create_dir(&occupied).unwrap();
        std::fs::write(occupied.join("keep"), b"original").unwrap();
        assert!(
            export_project_contents(&source, base.path(), "project", &occupied, true, None)
                .await
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(std::fs::read(occupied.join("keep")).unwrap(), b"original");
        let recursive = base.path().join("source/nested-export");
        assert!(
            export_project_contents(&source, base.path(), "project", &recursive, true, None)
                .await
                .unwrap_err()
                .contains("outside")
        );
        assert!(!recursive.exists());
        let missing = base.path().join("unknown.zip");
        assert!(
            export_project_contents(&source, base.path(), "unknown", &missing, false, None)
                .await
                .is_err()
        );
        assert!(!missing.exists());
    }

    #[tokio::test]
    async fn shared_export_idle_gate_scopes_running_sessions_and_jobs() {
        let base = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&base.path().join("test.sqlite"))
            .await
            .unwrap();
        for project in ["chosen", "other"] {
            store
                .create_project(
                    project,
                    project,
                    base.path().join(project).to_str().unwrap(),
                )
                .await
                .unwrap();
            store
                .create_frame(
                    &format!("frame-{project}"),
                    project,
                    "Conversation",
                    "model",
                )
                .await
                .unwrap();
        }
        ensure_project_export_idle(
            &store,
            "chosen",
            &HashSet::from(["frame-other".to_string()]),
        )
        .await
        .unwrap();
        assert!(ensure_project_export_idle(
            &store,
            "chosen",
            &HashSet::from(["frame-chosen".to_string()])
        )
        .await
        .unwrap_err()
        .contains("running sessions"));
        let mut run =
            wisp_store::RunRecord::new("job-other", "other", "local", "Analysis", "command");
        run.status = wisp_store::RunStatus::Running;
        store.create_run(&run).await.unwrap();
        ensure_project_export_idle(&store, "chosen", &HashSet::new())
            .await
            .unwrap();
        run.id = "job-chosen".into();
        run.project_id = "chosen".into();
        store.create_run(&run).await.unwrap();
        assert!(
            ensure_project_export_idle(&store, "chosen", &HashSet::new())
                .await
                .unwrap_err()
                .contains("running jobs")
        );
    }

    async fn directory_fixture(base: &Path) -> PathBuf {
        let workspace = base.join("source");
        std::fs::create_dir_all(workspace.join("empty")).unwrap();
        std::fs::create_dir_all(workspace.join(".wisp/artifacts")).unwrap();
        std::fs::write(workspace.join(".wisp/artifacts/plot.txt"), "figure").unwrap();
        let source = wisp_store::Store::open(&base.join("source.sqlite"))
            .await
            .unwrap();
        source
            .create_project("project", "Study", workspace.to_str().unwrap())
            .await
            .unwrap();
        for frame in ["frame-1", "frame-2", "frame-3"] {
            source
                .create_frame(frame, "project", frame, "model")
                .await
                .unwrap();
            source
                .append_message(frame, 1, &wisp_llm::Message::user("saved conversation"))
                .await
                .unwrap();
        }
        source
            .save_artifact(
                "artifact",
                "project",
                "frame-1",
                "plot.txt",
                "text/plain",
                workspace.join(".wisp/artifacts/plot.txt").to_str().unwrap(),
            )
            .await
            .unwrap();
        let database = base.join("snapshot.sqlite");
        let stats = source
            .export_project_database("project", &database)
            .await
            .unwrap();
        assert_eq!((stats.frames, stats.messages, stats.artifacts), (3, 3, 1));
        let project = ArchivedProject {
            id: "project".into(),
            name: "Study".into(),
            description: String::new(),
        };
        let package = base.join("package");
        export_project_contents(&source, base, "project", &package, true, None)
            .await
            .unwrap();
        write_project_archive(
            &base.join("project.zip"),
            &database,
            &workspace,
            &base.join("project.zip"),
            project,
            &stats,
            None,
        )
        .unwrap();
        package
    }

    #[tokio::test]
    async fn reopening_an_edited_package_uses_live_project_records() {
        let base = tempfile::tempdir().unwrap();
        let package = directory_fixture(base.path()).await;
        let original_metadata = std::fs::read(package.join(DATABASE_PATH)).unwrap();
        let store = wisp_store::Store::open_application(&base.path().join("device.sqlite"))
            .await
            .unwrap();
        store
            .set_setting("decentralized_project_storage", "true")
            .await
            .unwrap();
        import_project_directory(&store, base.path(), &package, None)
            .await
            .unwrap();
        store
            .append_message(
                "frame-1",
                2,
                &wisp_llm::Message::user("written after importing the package"),
            )
            .await
            .unwrap();
        store.delete_project("project").await.unwrap();
        let fresh = wisp_store::Store::open_application(&base.path().join("fresh.sqlite"))
            .await
            .unwrap();
        import_project_directory(&fresh, base.path(), &package, None)
            .await
            .unwrap();
        assert_eq!(fresh.message_count("frame-1").await.unwrap(), 2);
        assert_eq!(
            std::fs::read(package.join(DATABASE_PATH)).unwrap(),
            original_metadata
        );
        let collected =
            collect_workspace(&package.join(WORKSPACE_PREFIX), &base.path().join("unused"))
                .unwrap();
        assert!(!collected
            .entries
            .iter()
            .any(|entry| entry.archive_path.contains("project.sqlite")
                || entry.archive_path == ".wisp/project.json"));
    }

    #[tokio::test]
    async fn directory_and_zip_restore_the_same_complete_project() {
        let base = tempfile::tempdir().unwrap();
        let package = directory_fixture(base.path()).await;
        let before = std::fs::read(package.join(DATABASE_PATH)).unwrap();
        let (folder_manifest, _) = read_project_directory(&package).unwrap();
        let zip_manifest = read_manifest(&base.path().join("project.zip")).unwrap();
        assert_eq!(
            serde_json::to_value(folder_manifest.contents).unwrap(),
            serde_json::to_value(zip_manifest.contents).unwrap()
        );
        let folders = wisp_store::Store::open(&base.path().join("folders.sqlite"))
            .await
            .unwrap();
        let archives = wisp_store::Store::open(&base.path().join("archives.sqlite"))
            .await
            .unwrap();
        let id = import_project_directory(&folders, &base.path().join("app"), &package, None)
            .await
            .unwrap();
        assert_eq!(id, "project");
        assert_eq!(
            folders.get_project("project").await.unwrap().unwrap().1,
            dunce::canonicalize(package.join(WORKSPACE_PREFIX))
                .unwrap()
                .to_string_lossy()
        );
        std::fs::create_dir(base.path().join("unzipped")).unwrap();
        import_archived_project(
            &archives,
            &base.path().join("app"),
            &base.path().join("project.zip"),
            &base.path().join("unzipped"),
        )
        .await
        .unwrap();
        for (store, expected_root) in [
            (&folders, package.join(WORKSPACE_PREFIX)),
            (&archives, base.path().join("unzipped/Study")),
        ] {
            let (_, _, root) = store.get_project_meta("project").await.unwrap().unwrap();
            assert_eq!(
                std::fs::canonicalize(&root).unwrap(),
                std::fs::canonicalize(expected_root).unwrap()
            );
            assert_eq!(
                store.list_project_frame_ids("project").await.unwrap().len(),
                3
            );
            for frame in ["frame-1", "frame-2", "frame-3"] {
                assert_eq!(store.load_messages(frame).await.unwrap().len(), 1);
            }
            let artifact = store.get_artifact("artifact").await.unwrap().unwrap();
            assert_eq!(std::fs::read(&artifact.2).unwrap(), b"figure");
            assert!(Path::new(&root).join("empty").is_dir());
        }
        assert_eq!(std::fs::read(package.join(DATABASE_PATH)).unwrap(), before);
        assert!(
            import_project_directory(&folders, &base.path().join("app"), &package, None)
                .await
                .unwrap_err()
                .contains("already present")
        );
        assert_eq!(
            folders
                .list_project_frame_ids("project")
                .await
                .unwrap()
                .len(),
            3
        );
        assert_eq!(std::fs::read(package.join(DATABASE_PATH)).unwrap(), before);
    }

    #[tokio::test]
    async fn invalid_directory_metadata_never_registers_or_changes_source() {
        let base = tempfile::tempdir().unwrap();
        let package = directory_fixture(base.path()).await;
        let store = wisp_store::Store::open(&base.path().join("target.sqlite"))
            .await
            .unwrap();
        let app = base.path().join("app");
        // A plain working folder must not fall through to creating an empty project.
        assert!(
            import_project_directory(&store, &app, &base.path().join("source"), None)
                .await
                .unwrap_err()
                .contains("project_folder_invalid")
        );
        let manifest = std::fs::read(package.join(MANIFEST_PATH)).unwrap();
        for replacement in [
            b"broken".to_vec(),
            {
                let mut value: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
                value["archive_version"] = 999.into();
                serde_json::to_vec(&value).unwrap()
            },
            {
                let mut value: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
                value["project"]["id"] = "another-project".into();
                serde_json::to_vec(&value).unwrap()
            },
        ] {
            std::fs::write(package.join(MANIFEST_PATH), &replacement).unwrap();
            assert!(import_project_directory(&store, &app, &package, None)
                .await
                .is_err());
            assert!(store.get_project("project").await.unwrap().is_none());
            assert!(store
                .get_project("another-project")
                .await
                .unwrap()
                .is_none());
            assert_eq!(
                std::fs::read(package.join(MANIFEST_PATH)).unwrap(),
                replacement
            );
        }
        std::fs::write(package.join(MANIFEST_PATH), &manifest).unwrap();
        std::fs::write(package.join(DATABASE_PATH), b"corrupted sqlite").unwrap();
        assert!(import_project_directory(&store, &app, &package, None)
            .await
            .unwrap_err()
            .contains("project_folder_metadata_invalid"));
        assert!(store.get_project("project").await.unwrap().is_none());
        assert_eq!(
            std::fs::read(package.join(DATABASE_PATH)).unwrap(),
            b"corrupted sqlite"
        );
        std::fs::remove_file(package.join(DATABASE_PATH)).unwrap();
        assert!(import_project_directory(&store, &app, &package, None)
            .await
            .unwrap_err()
            .contains("project_folder_invalid"));
        assert!(!package.join(DATABASE_PATH).exists());
        assert_eq!(
            std::fs::read(package.join("workspace/.wisp/artifacts/plot.txt")).unwrap(),
            b"figure"
        );
    }

    #[tokio::test]
    async fn directory_export_refuses_recursion_and_existing_destinations() {
        let base = tempfile::tempdir().unwrap();
        let package = directory_fixture(base.path()).await;
        for destination in [base.path().join("source/nested"), package.clone()] {
            assert!(stage_project_directory(
                &destination,
                &base.path().join("snapshot.sqlite"),
                &base.path().join("source"),
                sample_manifest().project,
                &wisp_store::ProjectTransferStats::default(),
                None
            )
            .is_err());
        }
        assert!(!base.path().join("source/nested").exists());
        assert!(package.join(DATABASE_PATH).is_file());
        assert!(!std::fs::read_dir(base.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".wisp-export-")));
    }

    #[test]
    fn progress_reporter_throttles_same_stage_but_not_stage_changes_or_completion() {
        let start = Instant::now();
        let mut state = TransferReporterState::default();
        assert!(state.should_emit("writing", false, start));
        assert!(!state.should_emit("writing", false, start + Duration::from_millis(20)));
        assert!(state.should_emit("validating", false, start + Duration::from_millis(20)));
        assert!(state.should_emit("validating", true, start + Duration::from_millis(21)));
        assert!(state.should_emit(
            "validating",
            false,
            start + PROGRESS_EVENT_INTERVAL + Duration::from_millis(21),
        ));
    }

    fn sample_manifest() -> ProjectArchiveManifest {
        ProjectArchiveManifest {
            archive_kind: ARCHIVE_KIND.into(),
            archive_version: ARCHIVE_VERSION,
            exported_at: "2026-07-12T00:00:00Z".into(),
            source_os: "windows".into(),
            source_app_version: "0.10.0".into(),
            project: ArchivedProject {
                id: "project-1".into(),
                name: "Cross-platform study".into(),
                description: String::new(),
            },
            contents: ArchivedContents::default(),
            path_policy: ArchivedPathPolicy {
                workspace_paths: "relative-forward-slash".into(),
                remote_references: "preserved-not-reconnected".into(),
                machine_local_state: "excluded".into(),
            },
            skipped_paths: vec![],
        }
    }

    #[test]
    fn archive_roundtrip_preserves_workspace_files() {
        let token = uuid::Uuid::new_v4();
        let base = std::env::temp_dir().join(format!("wisp_project_archive_{token}"));
        let workspace = base.join("source");
        let extracted = base.join("extracted");
        let database = base.join("project.sqlite");
        let extracted_database = base.join("extracted.sqlite");
        let archive = base.join("project.zip");
        std::fs::create_dir_all(workspace.join("figures")).unwrap();
        std::fs::write(workspace.join("figures/plot.txt"), b"plot").unwrap();
        let snapshot = workspace.join(".wisp/artifacts/sha256/ab/abcdef.png");
        std::fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        std::fs::write(&snapshot, b"snapshot").unwrap();
        let candidate_blob = workspace.join(".wisp/method-search/run-1/blobs/ca/candidate.py");
        std::fs::create_dir_all(candidate_blob.parent().unwrap()).unwrap();
        std::fs::write(&candidate_blob, b"candidate").unwrap();
        std::fs::write(&database, b"sqlite-placeholder").unwrap();
        let stats = wisp_store::ProjectTransferStats::default();
        write_project_archive(
            &archive,
            &database,
            &workspace,
            &archive,
            sample_manifest().project,
            &stats,
            None,
        )
        .unwrap();
        let manifest = read_manifest(&archive).unwrap();
        assert_eq!(manifest.source_os, std::env::consts::OS);
        assert_eq!(manifest.contents.workspace_files, 3);
        assert_eq!(manifest.contents.workspace_bytes, 21);
        verify_project_archive(&archive, &manifest, &base.join("verified.sqlite"), None).unwrap();
        std::fs::create_dir_all(&extracted).unwrap();
        extract_project_archive(&archive, &extracted, &extracted_database, &manifest, None)
            .unwrap();
        assert_eq!(
            std::fs::read(extracted.join("figures/plot.txt")).unwrap(),
            b"plot"
        );
        assert_eq!(
            std::fs::read(extracted.join(".wisp/artifacts/sha256/ab/abcdef.png")).unwrap(),
            b"snapshot"
        );
        assert_eq!(
            std::fs::read(extracted.join(".wisp/method-search/run-1/blobs/ca/candidate.py"))
                .unwrap(),
            b"candidate"
        );
        assert_eq!(
            std::fs::read(extracted_database).unwrap(),
            b"sqlite-placeholder"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn temporary_archive_is_hidden_beside_the_final_destination() {
        let destination = Path::new("C:/exports/wisp-project-study.zip");
        let temporary = temporary_archive_path(destination).unwrap();
        assert_eq!(temporary.parent(), destination.parent());
        assert!(temporary
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".wisp-project-study.zip."));
        assert!(temporary
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".partial"));
    }

    #[test]
    fn verification_rejects_a_manifest_that_does_not_match_the_workspace() {
        let base = std::env::temp_dir().join(format!(
            "wisp_project_archive_mismatch_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let archive = base.join("mismatch.zip");
        let mut manifest = sample_manifest();
        manifest.contents.workspace_files = 2;
        manifest.contents.workspace_bytes = 2;

        let output = std::fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(output);
        zip.start_file(DATABASE_PATH, zip_options(None, false))
            .unwrap();
        zip.write_all(b"sqlite").unwrap();
        zip.start_file("workspace/figures/plot.txt", zip_options(None, false))
            .unwrap();
        zip.write_all(b"x").unwrap();
        zip.start_file(MANIFEST_PATH, zip_options(None, false))
            .unwrap();
        zip.write_all(&serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        zip.finish().unwrap();

        let manifest = read_manifest(&archive).unwrap();
        assert_eq!(
            verify_project_archive(&archive, &manifest, &base.join("verified.sqlite"), None)
                .unwrap_err(),
            "project archive workspace is incomplete or inconsistent"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn workspace_collection_stops_at_the_entry_limit() {
        let base =
            std::env::temp_dir().join(format!("wisp_project_entry_limit_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(base.join(name), b"x").unwrap();
        }

        let error = match collect_workspace_capped(&base, &base.join("excluded"), 2) {
            Ok(_) => panic!("workspace entry limit was not enforced"),
            Err(error) => error,
        };
        assert!(error.contains("more than 2 entries"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn destination_folder_is_cross_platform_safe_and_non_destructive() {
        let base =
            std::env::temp_dir().join(format!("wisp_project_destination_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("A-B")).unwrap();
        assert_eq!(directory_component(r#"A:B*"#), "A-B-");
        assert_eq!(
            unique_destination(&base, r#"A:B*"#).unwrap(),
            base.join("A-B-")
        );
        assert_eq!(
            unique_destination(&base, "A-B").unwrap(),
            base.join("A-B-2")
        );
        let _ = std::fs::remove_dir_all(base);
    }
}
