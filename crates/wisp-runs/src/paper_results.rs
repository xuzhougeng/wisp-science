//! The figures and tables of a paper, taken from what the project made.
//!
//! A researcher works in conversations; at the end the paper needs a few of
//! the files those conversations left behind. This finds them without
//! anybody registering anything, puts one into the paper, notices when it was
//! made again or when what it was made from changed, and keeps the outline's
//! numbering in order.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, ensure, Context, Result};
use wisp_store::{
    same_workspace_path, workspace_path_of, ArtifactCaptureTiming, ArtifactVersionContext,
    ArtifactVersionDraft, EvidenceBinding, EvidenceBindingDraft, EvidenceSelectionState,
    EvidenceSourceKind, EvidenceVisibility, ExecutionFile, PublicationItem, PublicationItemKind,
    PublicationRevisionState, StateScope, Store,
};

use crate::execution_outputs::hash_file;
use crate::snapshot_store::{capture_file, SnapshotPolicy, DEFAULT_SNAPSHOT_LIMIT};

/// The project's newest results are offered; older ones are still reached by
/// path.
const OFFERED_LIMIT: usize = 200;
/// A larger file is compared by its size alone.
const COMPARE_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    Figure,
    Table,
}

impl ResultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Figure => "figure",
            Self::Table => "table",
        }
    }
}

fn extension(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// What a file would be in a paper, by its type.
pub fn result_kind(path: &str) -> Option<ResultKind> {
    match extension(path).as_str() {
        "png" | "jpg" | "jpeg" | "svg" | "pdf" | "tif" | "tiff" | "eps" | "webp" => {
            Some(ResultKind::Figure)
        }
        "csv" | "tsv" | "xlsx" | "xls" => Some(ResultKind::Table),
        _ => None,
    }
}

pub fn is_result_path(path: &str) -> bool {
    result_kind(path).is_some()
}

/// Kept by the project for itself, not a result of the researcher's.
fn is_internal(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|part| part.starts_with('.') || part == "node_modules" || part == "__pycache__")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredFile {
    pub version_id: String,
    pub artifact_id: String,
    pub name: String,
    pub path: String,
    /// A new version was kept; otherwise the content was already known.
    pub registered: bool,
}

/// Registers the project file at `path` as a result, at the content it has
/// now, and returns the exact version to bind. Content the project already
/// knows at that path keeps its version, and with it the run that made it.
/// `frame` is the conversation a new result is recorded under; without one
/// it is the conversation that made the file.
pub async fn register_file(
    store: &Store,
    scope: &StateScope,
    frame: Option<&str>,
    root: &Path,
    path: &str,
) -> Result<RegisteredFile> {
    let project = scope.project_id();
    let root = dunce::canonicalize(root).context("The project folder is not available")?;
    let typed = PathBuf::from(path.trim());
    let source = if typed.is_absolute() {
        typed
    } else {
        root.join(typed)
    };
    let real = dunce::canonicalize(&source).map_err(|_| anyhow!("No file at {path}"))?;
    let inside = real.strip_prefix(&root).map_err(|_| {
        anyhow!(
            "{path} is outside the project folder. Copy the file into the project, or \
             harvest it from its run, then set it as evidence."
        )
    })?;
    ensure!(real.is_file(), "{path} is not a file");
    let relative = inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    ensure!(
        !relative.is_empty()
            && !relative
                .split('/')
                .any(|part| part == ".wisp" || part == ".git"),
        "{path} is not a project file that can be evidence"
    );
    let capture_root = root.clone();
    let capture_source = real.clone();
    let captured = tokio::task::spawn_blocking(move || {
        capture_file(
            &capture_root,
            &capture_source,
            SnapshotPolicy::UpTo(DEFAULT_SNAPSHOT_LIMIT),
        )
    })
    .await
    .context("The file could not be read")?
    .map_err(|error| anyhow!("{path} could not be registered: {error}"))?;
    let name = real
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file")
        .to_owned();
    let logical_key = format!("path:{relative}");
    let artifact_id =
        wisp_store::scoped_logical_artifact_id(project, scope.scope_key(), &logical_key);
    let known = match scope {
        StateScope::Mainline { .. } => store.result_versions_at_path(project, &relative).await?,
        StateScope::Exploration { .. } => store
            .get_latest_artifact_version_context(&artifact_id)
            .await?
            .into_iter()
            .collect(),
    };
    let same: Vec<&ArtifactVersionContext> = known
        .iter()
        .filter(|known| known.version.checksum.as_deref() == Some(captured.checksum.as_str()))
        .collect();
    if let Some(found) = same
        .iter()
        .find(|known| known.version.producing_run_id.is_some())
        .or_else(|| {
            same.iter()
                .find(|known| known.version.artifact_id == artifact_id)
        })
        .or(same.first())
    {
        return Ok(RegisteredFile {
            version_id: found.version.id.clone(),
            artifact_id: found.version.artifact_id.clone(),
            name,
            path: relative,
            registered: false,
        });
    }
    let frame = match frame {
        Some(frame) => frame.to_owned(),
        None => {
            let made_in = store
                .producing_execution(
                    project,
                    &relative,
                    Some(&captured.checksum),
                    chrono::Utc::now().timestamp(),
                )
                .await?
                .map(|found| found.log.frame_id)
                .or_else(|| known.first().map(|known| known.root_frame_id.clone()));
            match made_in {
                Some(frame) => frame,
                None => store
                    .latest_project_conversation(project)
                    .await?
                    .context("Start a conversation in this project first")?,
            }
        }
    };
    let version_id = store
        .save_artifact_version(&ArtifactVersionDraft {
            version_id: None,
            artifact_id: artifact_id.clone(),
            project_id: project.to_owned(),
            root_frame_id: frame,
            filename: name.clone(),
            content_type: crate::mime::mime_for_path(&real).into(),
            storage_path: captured.storage_path,
            logical_key: Some(logical_key),
            size_bytes: i64::try_from(captured.size_bytes).ok(),
            checksum: Some(captured.checksum),
            producing_run_id: None,
            env_snapshot_hash: None,
            materialization: captured.materialization,
            capture_timing: ArtifactCaptureTiming::AtCreation,
        })
        .await?;
    Ok(RegisteredFile {
        version_id,
        artifact_id,
        name,
        path: relative,
        registered: true,
    })
}

/// The project-relative path of the result a binding names.
pub fn bound_path(binding: &EvidenceBinding) -> Option<String> {
    let snapshot: serde_json::Value = serde_json::from_str(&binding.source_snapshot_json).ok()?;
    workspace_path_of(snapshot.get("logical_key")?.as_str()?).map(str::to_owned)
}

fn bound_artifact(binding: &EvidenceBinding) -> Option<String> {
    let snapshot: serde_json::Value = serde_json::from_str(&binding.source_snapshot_json).ok()?;
    snapshot.get("artifact_id")?.as_str().map(str::to_owned)
}

/// Whether `binding` is the same result as the one at `path` or registered
/// as `artifact`, at whatever content.
pub fn same_result(binding: &EvidenceBinding, artifact: Option<&str>, path: Option<&str>) -> bool {
    binding.source_kind == EvidenceSourceKind::ArtifactVersion
        && (artifact.is_some() && bound_artifact(binding).as_deref() == artifact
            || path.is_some_and(|path| {
                bound_path(binding).is_some_and(|bound| same_workspace_path(&bound, path))
            }))
}

/// How a paper's file compares with the one in the project folder now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    Current,
    /// Made again, or edited, since it was put into the paper.
    Changed,
    /// No longer in the project folder; the paper's own copy remains.
    Missing,
}

impl FileState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Changed => "changed",
            Self::Missing => "missing",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceFile {
    pub binding_id: String,
    pub path: String,
    pub state: FileState,
    /// The files it was made from that have other content now, so it may
    /// have to be made again. Not told for a file that already was.
    pub changed_inputs: Vec<String>,
}

fn file_state(root: &Path, path: &str, checksum: &str, size: Option<i64>) -> FileState {
    let Ok(file) = wisp_tools::safety::resolve_under_root(root, path) else {
        return FileState::Missing;
    };
    let Ok(metadata) = std::fs::metadata(&file) else {
        return FileState::Missing;
    };
    if !metadata.is_file() {
        return FileState::Missing;
    }
    if size.is_some_and(|size| u64::try_from(size).ok() != Some(metadata.len())) {
        return FileState::Changed;
    }
    match hash_file(&file, COMPARE_LIMIT) {
        Ok(Some((now, _))) if now != checksum => FileState::Changed,
        Err(_) => FileState::Missing,
        _ => FileState::Current,
    }
}

/// The project files `result` was made from, at the content they had then: the
/// inputs of its run, or what the code that left exactly this content read.
/// Empty when that was not recorded.
pub(crate) async fn recorded_inputs(
    store: &Store,
    result: &ArtifactVersionContext,
) -> Result<Vec<ExecutionFile>> {
    let Some(run) = result.version.producing_run_id.as_deref() else {
        let path = result.logical_key.as_deref().and_then(workspace_path_of);
        return match (path, result.version.checksum.as_deref()) {
            (Some(path), Some(checksum)) => {
                store
                    .inputs_of_execution_result(&result.project_id, path, checksum)
                    .await
            }
            _ => Ok(Vec::new()),
        };
    };
    let mut inputs = Vec::new();
    for input in store.list_run_inputs(run).await? {
        let Some(version) = input.artifact_version_id.as_deref() else {
            continue;
        };
        let Some(read) = store.get_artifact_version_context(version).await? else {
            continue;
        };
        let path = read.logical_key.as_deref().and_then(workspace_path_of);
        if let (Some(path), Some(sha256), Some(size_bytes)) =
            (path, read.version.checksum, read.version.size_bytes)
        {
            inputs.push(ExecutionFile {
                path: path.to_owned(),
                sha256,
                size_bytes,
            });
        }
    }
    Ok(inputs)
}

/// Which of `inputs` have other content in the project folder now. One that
/// is gone is not: data is often cleared away once its figures are made.
/// `compared` keeps the answers, as figures often share their inputs.
pub(crate) fn changed_inputs(
    root: &Path,
    inputs: &[ExecutionFile],
    compared: &mut HashMap<(String, String), bool>,
) -> Vec<String> {
    inputs
        .iter()
        .filter(|input| {
            *compared
                .entry((input.path.clone(), input.sha256.clone()))
                .or_insert_with(|| {
                    file_state(root, &input.path, &input.sha256, Some(input.size_bytes))
                        == FileState::Changed
                })
        })
        .map(|input| input.path.clone())
        .collect()
}

/// Compares every bound file that has a place in the project folder with
/// what is there now, and so what it was made from.
pub async fn evidence_files(
    store: &Store,
    root: &Path,
    bindings: &[EvidenceBinding],
) -> Result<Vec<EvidenceFile>> {
    let mut bound = Vec::new();
    for binding in bindings {
        let Some(version_id) = binding.artifact_version_id.as_deref() else {
            continue;
        };
        let Some(context) = store.get_artifact_version_context(version_id).await? else {
            continue;
        };
        let inputs = recorded_inputs(store, &context).await?;
        let path = context.logical_key.as_deref().and_then(workspace_path_of);
        if let (Some(path), Some(checksum)) = (path, context.version.checksum) {
            bound.push((
                binding.id.clone(),
                path.to_owned(),
                checksum,
                context.version.size_bytes,
                inputs,
            ));
        }
    }
    let root = root.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || {
        let mut compared = HashMap::new();
        bound
            .into_iter()
            .map(|(binding_id, path, checksum, size, inputs)| {
                let state = file_state(&root, &path, &checksum, size);
                EvidenceFile {
                    changed_inputs: match state {
                        FileState::Changed => Vec::new(),
                        _ => changed_inputs(&root, &inputs, &mut compared),
                    },
                    state,
                    binding_id,
                    path,
                }
            })
            .collect()
    })
    .await?)
}

/// A result of the project that is in no figure or table of the paper yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferedResult {
    pub name: String,
    pub kind: ResultKind,
    /// The file, and the same figure in other formats, the one that can be
    /// shown first. Empty for a result that only a run has kept.
    pub paths: Vec<String>,
    /// A result with no file in the project folder, e.g. harvested from a
    /// remote run.
    pub artifact_id: Option<String>,
    pub size_bytes: u64,
    /// When it was last made, in seconds.
    pub made_at: i64,
    /// The conversation that made it.
    pub session_id: Option<String>,
    pub session_title: Option<String>,
    /// The run that made it.
    pub run_title: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfferedResults {
    pub results: Vec<OfferedResult>,
    /// Older results left out.
    pub more: usize,
}

/// Formats the app can show come first, so a figure kept as PNG and PDF is
/// recognised at a glance.
fn preview_rank(path: &str) -> usize {
    match extension(path).as_str() {
        "png" => 0,
        "jpg" | "jpeg" | "webp" => 1,
        "svg" => 2,
        "pdf" => 3,
        _ => 4,
    }
}

/// The results the project made that `revision_id` does not use yet, newest
/// first. A file counts when a conversation or a run of the project made it,
/// or when a reply showed it as an image; the data a project started from
/// does not.
pub async fn offered_results(
    store: &Store,
    project_id: &str,
    root: &Path,
    revision_id: Option<&str>,
) -> Result<OfferedResults> {
    let bindings = match revision_id {
        Some(revision) => store.list_evidence_bindings(revision).await?,
        None => Vec::new(),
    };
    let used_paths: HashSet<String> = bindings.iter().filter_map(bound_path).collect();
    let used_artifacts: HashSet<String> = bindings.iter().filter_map(bound_artifact).collect();

    #[derive(Clone, Default)]
    struct Origin {
        session: Option<(String, Option<String>)>,
        run: Option<String>,
        at: i64,
    }
    let mut files: Vec<(String, Origin)> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for written in store.files_written_in_project(project_id).await? {
        if !is_result_path(&written.path) || is_internal(&written.path) {
            continue;
        }
        seen.insert(written.path.clone(), files.len());
        files.push((
            written.path,
            Origin {
                session: Some((written.frame_id, written.conversation)),
                run: None,
                at: written.written_at,
            },
        ));
    }
    let mut kept = Vec::new();
    for result in store.latest_project_results(project_id).await? {
        let Some(kind) = result_kind(&result.filename) else {
            continue;
        };
        let run = match result.version.producing_run_id.as_deref() {
            Some(run) => store.get_run(run).await?.map(|run| run.title),
            None => None,
        };
        let path = result
            .logical_key
            .as_deref()
            .and_then(workspace_path_of)
            .map(str::to_owned);
        match path {
            Some(path) if seen.contains_key(&path) => {
                let origin = &mut files[seen[&path]].1;
                if run.is_some() {
                    origin.run = run;
                }
            }
            Some(path) if !is_internal(&path) => {
                // A reply can link anything; an image in it is a result, a
                // PDF or a table is as likely something that was read.
                let shown = kind == ResultKind::Figure && extension(&path) != "pdf";
                if run.is_some() || shown {
                    seen.insert(path.clone(), files.len());
                    files.push((
                        path,
                        Origin {
                            session: None,
                            run,
                            at: result.version.created_at,
                        },
                    ));
                }
            }
            Some(_) => {}
            None if run.is_some() && !used_artifacts.contains(&result.version.artifact_id) => kept
                .push(OfferedResult {
                    name: result.filename,
                    kind,
                    paths: Vec::new(),
                    artifact_id: Some(result.version.artifact_id),
                    size_bytes: result
                        .version
                        .size_bytes
                        .and_then(|size| u64::try_from(size).ok())
                        .unwrap_or_default(),
                    made_at: result.version.created_at,
                    session_id: None,
                    session_title: None,
                    run_title: run,
                }),
            None => {}
        }
    }

    let folder = root.to_path_buf();
    let present = tokio::task::spawn_blocking(move || {
        files
            .into_iter()
            .filter_map(|(path, origin)| {
                let file = wisp_tools::safety::resolve_under_root(&folder, &path).ok()?;
                let metadata = std::fs::metadata(file).ok()?;
                metadata.is_file().then_some((path, origin, metadata.len()))
            })
            .collect::<Vec<_>>()
    })
    .await?;

    // One figure saved as PNG and PDF is one figure.
    let mut groups: Vec<(String, Vec<(String, Origin, u64)>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (path, origin, size) in present {
        let key = match result_kind(&path) {
            Some(ResultKind::Figure) => {
                let stem = &path[..path.len() - extension(&path).len()];
                format!("figure:{stem}")
            }
            _ => format!("table:{path}"),
        };
        match index.get(&key) {
            Some(&at) => groups[at].1.push((path, origin, size)),
            None => {
                index.insert(key.clone(), groups.len());
                groups.push((key, vec![(path, origin, size)]));
            }
        }
    }
    let mut results = kept;
    for (_, mut members) in groups {
        let used = |path: &str| {
            used_paths
                .iter()
                .any(|used| same_workspace_path(used, path))
        };
        if members.iter().any(|(path, _, _)| used(path)) {
            continue;
        }
        members.sort_by_key(|(path, _, _)| preview_rank(path));
        let Some((first, _, size)) = members.first() else {
            continue;
        };
        let newest = members
            .iter()
            .max_by_key(|(_, origin, _)| origin.at)
            .map(|(_, origin, _)| origin.clone())
            .unwrap_or_default();
        let (session_id, session_title) = newest.session.unzip();
        results.push(OfferedResult {
            name: first.rsplit('/').next().unwrap_or(first).to_owned(),
            kind: result_kind(first).unwrap_or(ResultKind::Figure),
            artifact_id: None,
            size_bytes: *size,
            made_at: newest.at,
            session_id,
            session_title: session_title.flatten(),
            run_title: newest.run,
            paths: members.into_iter().map(|(path, _, _)| path).collect(),
        });
    }
    results.sort_by(|a, b| b.made_at.cmp(&a.made_at).then_with(|| a.name.cmp(&b.name)));
    let more = results.len().saturating_sub(OFFERED_LIMIT);
    results.truncate(OFFERED_LIMIT);
    Ok(OfferedResults { results, more })
}

/// Where a result goes in the paper.
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// An item the paper already has; otherwise one is added.
    pub item_id: Option<String>,
    /// The kind of an added item; by the file's type when unset.
    pub kind: Option<PublicationItemKind>,
    /// The title of an added item; the next free number when unset.
    pub title: Option<String>,
}

async fn draft_project(store: &Store, revision_id: &str) -> Result<String> {
    let revision = store
        .get_publication_revision(revision_id)
        .await?
        .context("That version of the paper no longer exists")?;
    ensure!(
        revision.state == PublicationRevisionState::Draft,
        "A finalized version of the paper cannot be changed"
    );
    Ok(store
        .get_publication(&revision.publication_id)
        .await?
        .context("That paper no longer exists")?
        .project_id)
}

/// Adds the figure or table a result named `file` starts, after everything
/// the outline has. Returns its id.
pub async fn add_item(
    store: &Store,
    revision_id: &str,
    file: &str,
    kind: Option<PublicationItemKind>,
    title: Option<&str>,
) -> Result<String> {
    let items = store.list_publication_items(revision_id).await?;
    let made = result_kind(file).unwrap_or(ResultKind::Figure);
    let kind = kind.unwrap_or(match made {
        ResultKind::Figure => PublicationItemKind::Figure,
        ResultKind::Table => PublicationItemKind::Table,
    });
    let item = PublicationItem {
        id: uuid::Uuid::new_v4().to_string(),
        revision_id: revision_id.to_owned(),
        parent_item_id: None,
        kind,
        title: title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| next_title(&items, kind, made)),
        content: String::new(),
        ordinal: items
            .iter()
            .map(|item| item.ordinal)
            .max()
            .map_or(0, |last| last + 1),
        metadata_json: "{}".into(),
        created_at: 0,
        updated_at: 0,
    };
    store.save_publication_item(&item).await?;
    Ok(item.id)
}

/// Puts the files at `paths`, or the registered result `artifact_id`, into
/// the paper as one figure or table. Returns the item they are in.
pub async fn place_result(
    store: &Store,
    root: &Path,
    revision_id: &str,
    paths: &[String],
    artifact_id: Option<&str>,
    place: &Place,
) -> Result<String> {
    let project = draft_project(store, revision_id).await?;
    let scope = StateScope::mainline(project.clone());
    // Everything is registered before the outline changes, so a file that
    // cannot be read leaves no empty figure behind.
    let mut versions = Vec::new();
    for path in paths {
        let file = register_file(store, &scope, None, root, path).await?;
        versions.push((file.version_id, file.artifact_id, Some(file.path)));
    }
    if let Some(artifact) = artifact_id {
        let found = store
            .get_latest_artifact_version_context(artifact)
            .await?
            .filter(|found| found.project_id == project)
            .context("That result is not in this project")?;
        let path = found
            .logical_key
            .as_deref()
            .and_then(workspace_path_of)
            .map(str::to_owned);
        versions.push((found.version.id, found.version.artifact_id, path));
    }
    ensure!(
        !versions.is_empty(),
        "Choose a result to put into the paper"
    );

    let items = store.list_publication_items(revision_id).await?;
    let item_id = match &place.item_id {
        Some(id) => {
            ensure!(
                items.iter().any(|item| &item.id == id),
                "That figure or table is no longer in the paper"
            );
            id.clone()
        }
        None => {
            let file = match paths.first() {
                Some(path) => path.clone(),
                None => store
                    .get_artifact_version_context(&versions[0].0)
                    .await?
                    .map(|found| found.filename)
                    .unwrap_or_default(),
            };
            add_item(
                store,
                revision_id,
                &file,
                place.kind,
                place.title.as_deref(),
            )
            .await?
        }
    };
    for (version, artifact, path) in versions {
        bind_result(
            store,
            revision_id,
            &item_id,
            &version,
            &artifact,
            path.as_deref(),
        )
        .await?;
    }
    Ok(item_id)
}

/// Binds an exact version to an item in the place of the same result at
/// another content, keeping what was said about it.
async fn bind_result(
    store: &Store,
    revision_id: &str,
    item_id: &str,
    version_id: &str,
    artifact_id: &str,
    path: Option<&str>,
) -> Result<()> {
    let bound: Vec<EvidenceBinding> = store
        .list_evidence_bindings(revision_id)
        .await?
        .into_iter()
        .filter(|binding| {
            binding.item_id.as_deref() == Some(item_id)
                && same_result(binding, Some(artifact_id), path)
        })
        .collect();
    if bound.iter().any(|binding| binding.source_id == version_id) {
        return Ok(());
    }
    let older = bound.first();
    store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: uuid::Uuid::new_v4().to_string(),
            revision_id: revision_id.to_owned(),
            item_id: Some(item_id.to_owned()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: version_id.to_owned(),
            purpose: older
                .map(|binding| binding.purpose.clone())
                .unwrap_or_default(),
            supported_claim_item_id: older
                .and_then(|binding| binding.supported_claim_item_id.clone()),
            selection_state: older.map_or(EvidenceSelectionState::Selected, |binding| {
                binding.selection_state
            }),
            visibility: older.map_or(EvidenceVisibility::Private, |binding| binding.visibility),
        })
        .await?;
    for binding in &bound {
        store.delete_evidence_binding(&binding.id).await?;
    }
    Ok(())
}

/// Takes the file a binding names at the content it has now.
pub async fn refresh_evidence(store: &Store, root: &Path, binding: &EvidenceBinding) -> Result<()> {
    let project = draft_project(store, &binding.revision_id).await?;
    let path = bound_path(binding).context("This evidence has no file in the project folder")?;
    let item = binding
        .item_id
        .as_deref()
        .context("This evidence belongs to no figure or table")?;
    let file = register_file(store, &StateScope::mainline(project), None, root, &path).await?;
    bind_result(
        store,
        &binding.revision_id,
        item,
        &file.version_id,
        &file.artifact_id,
        Some(&file.path),
    )
    .await
}

/// The number a title such as “Figure 3”, “Table S2. Genes” or “图 1” starts
/// with: the label before it, the number, and the rest. A panel (“Figure
/// 2B”) has no number of its own.
pub(crate) fn numbered(title: &str) -> Option<(&str, u32, &str)> {
    const LABELS: [&str; 10] = [
        "Supplementary Figure ",
        "Supplementary Table ",
        "Figure S",
        "Table S",
        "Figure ",
        "Table ",
        "附图",
        "附表",
        "图",
        "表",
    ];
    let label = LABELS.iter().find(|label| title.starts_with(**label))?;
    let after = &title[label.len()..];
    let digits_from = after.len() - after.trim_start().len();
    let digits = after[digits_from..]
        .chars()
        .take_while(char::is_ascii_digit)
        .count();
    let end = digits_from + digits;
    let number = after[digits_from..end].parse().ok()?;
    let rest = &after[end..];
    if rest.chars().next().is_some_and(char::is_alphanumeric) {
        return None;
    }
    Some((&title[..label.len() + digits_from], number, rest))
}

fn next_title(items: &[PublicationItem], kind: PublicationItemKind, made: ResultKind) -> String {
    let label = match (kind, made) {
        (PublicationItemKind::Figure, _) => "Figure ",
        (PublicationItemKind::Table, _) => "Table ",
        (_, ResultKind::Figure) => "Figure S",
        (_, ResultKind::Table) => "Table S",
    };
    let last = items
        .iter()
        .filter_map(|item| numbered(&item.title))
        .filter(|(of, _, _)| *of == label)
        .map(|(_, number, _)| number)
        .max()
        .unwrap_or(0);
    format!("{label}{}", last + 1)
}

/// Moves an item one place up or down among the items of its kind beside
/// it. When both carry a number they trade it, so the paper still counts
/// from the top.
pub async fn move_item(store: &Store, item_id: &str, revision_id: &str, up: bool) -> Result<()> {
    draft_project(store, revision_id).await?;
    let items = store.list_publication_items(revision_id).await?;
    let item = items
        .iter()
        .find(|item| item.id == item_id)
        .context("That figure or table is no longer in the paper")?;
    let beside: Vec<&PublicationItem> = items
        .iter()
        .filter(|other| other.parent_item_id == item.parent_item_id && other.kind == item.kind)
        .collect();
    let at = beside
        .iter()
        .position(|other| other.id == item.id)
        .unwrap_or_default();
    let other = if up {
        at.checked_sub(1).map(|before| beside[before])
    } else {
        beside.get(at + 1).copied()
    };
    let Some(other) = other else {
        return Ok(());
    };
    let (title, other_title) = match (numbered(&item.title), numbered(&other.title)) {
        (Some((label, number, rest)), Some((other_label, other_number, other_rest)))
            if label == other_label =>
        {
            (
                format!("{label}{other_number}{rest}"),
                format!("{other_label}{number}{other_rest}"),
            )
        }
        _ => (item.title.clone(), other.title.clone()),
    };
    store
        .arrange_publication_items(
            revision_id,
            &[
                (item.id.clone(), other.ordinal, title),
                (other.id.clone(), item.ordinal, other_title),
            ],
        )
        .await
}

/// Takes an item out of the paper with everything bound to it, and closes
/// the gap its number leaves. The files stay in the project.
pub async fn remove_item(store: &Store, item_id: &str, revision_id: &str) -> Result<()> {
    draft_project(store, revision_id).await?;
    let items = store.list_publication_items(revision_id).await?;
    let item = items
        .iter()
        .find(|item| item.id == item_id)
        .context("That figure or table is no longer in the paper")?;
    let removed = numbered(&item.title);
    store.delete_publication_item(item_id).await?;
    let Some((label, number, _)) = removed else {
        return Ok(());
    };
    let left = store.list_publication_items(revision_id).await?;
    // Another item with the same number means the gap is not one.
    let shifted: Vec<(String, i64, String)> = left
        .iter()
        .filter_map(|other| {
            let (other_label, other_number, rest) = numbered(&other.title)?;
            (other_label == label).then_some((other, other_number, rest))
        })
        .map(|(other, other_number, rest)| {
            let number = if other_number > number {
                other_number - 1
            } else {
                other_number
            };
            (
                other.id.clone(),
                other.ordinal,
                format!("{label}{number}{rest}"),
            )
        })
        .collect();
    let taken = left
        .iter()
        .filter_map(|other| numbered(&other.title))
        .any(|(other_label, other_number, _)| other_label == label && other_number == number);
    if taken || shifted.is_empty() {
        return Ok(());
    }
    store.arrange_publication_items(revision_id, &shifted).await
}

/// Renames an item, keeping everything else about it.
pub async fn rename_item(
    store: &Store,
    item_id: &str,
    revision_id: &str,
    title: &str,
) -> Result<()> {
    draft_project(store, revision_id).await?;
    let title = title.trim();
    ensure!(!title.is_empty(), "A title is needed");
    let item = store
        .list_publication_items(revision_id)
        .await?
        .into_iter()
        .find(|item| item.id == item_id)
        .context("That figure or table is no longer in the paper")?;
    store
        .save_publication_item(&PublicationItem {
            title: title.to_owned(),
            ..item
        })
        .await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::execution_outputs;
    use wisp_store::{ExecLog, PublicationRevision, RunRecord};

    /// A project folder with a conversation and a draft paper.
    pub(crate) struct Project {
        pub store: Store,
        pub root: PathBuf,
        pub draft: PublicationRevision,
    }

    impl Drop for Project {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }

    impl Project {
        pub async fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("wisp_paper_results_{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let store = Store::open(Path::new(":memory:")).await.unwrap();
            store
                .create_project("p", "P", &root.to_string_lossy())
                .await
                .unwrap();
            store.create_frame("f", "p", "OPERON", "m").await.unwrap();
            store
                .create_publication("paper", "p", "T cells: a study", "")
                .await
                .unwrap();
            let draft = store
                .create_publication_revision("draft", "paper", None, "Submission")
                .await
                .unwrap();
            Self { store, root, draft }
        }

        pub fn write(&self, path: &str, content: &[u8]) {
            let file = self.root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }

        /// What a conversation does when its code writes files.
        pub async fn execute(
            &self,
            id: &str,
            source: &str,
            read: &[&str],
            files: &[(&str, &[u8])],
        ) {
            for (path, content) in files {
                self.write(path, content);
            }
            let written: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
            self.store
                .insert_execution_log(&ExecLog {
                    id: id.into(),
                    frame_id: "f".into(),
                    cell_index: self.store.next_cell_index("f").await.unwrap(),
                    tool: "python".into(),
                    language: "python".into(),
                    source: source.into(),
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_status: "ok".into(),
                    wall_s: None,
                    files_written: written.clone(),
                    files_read: read.iter().map(|path| (*path).to_owned()).collect(),
                    env_hash: None,
                })
                .await
                .unwrap();
            let read: Vec<String> = read.iter().map(|path| (*path).to_owned()).collect();
            let kept = execution_outputs::measure(&self.root, &written, &read);
            execution_outputs::keep(&self.store, id, &kept).await;
        }

        pub async fn place(&self, paths: &[&str], place: Place) -> String {
            let paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
            place_result(&self.store, &self.root, "draft", &paths, None, &place)
                .await
                .unwrap()
        }

        pub async fn titles(&self) -> Vec<String> {
            let mut items = self.store.list_publication_items("draft").await.unwrap();
            items.sort_by_key(|item| item.ordinal);
            items.into_iter().map(|item| item.title).collect()
        }

        async fn offered(&self) -> Vec<OfferedResult> {
            offered_results(&self.store, "p", &self.root, Some("draft"))
                .await
                .unwrap()
                .results
        }

        async fn changed_inputs(&self, path: &str) -> Vec<String> {
            let bindings = self.store.list_evidence_bindings("draft").await.unwrap();
            evidence_files(&self.store, &self.root, &bindings)
                .await
                .unwrap()
                .into_iter()
                .find(|file| file.path == path)
                .unwrap()
                .changed_inputs
        }

        async fn states(&self) -> Vec<(String, FileState)> {
            let bindings = self.store.list_evidence_bindings("draft").await.unwrap();
            let mut states: Vec<_> = evidence_files(&self.store, &self.root, &bindings)
                .await
                .unwrap()
                .into_iter()
                .map(|file| (file.path, file.state))
                .collect();
            states.sort_by(|a, b| a.0.cmp(&b.0));
            states
        }
    }

    #[test]
    fn only_whole_numbers_after_a_known_label_count() {
        assert_eq!(numbered("Figure 3"), Some(("Figure ", 3, "")));
        assert_eq!(numbered("Table S2. Genes"), Some(("Table S", 2, ". Genes")));
        assert_eq!(numbered("图 1：生存曲线"), Some(("图 ", 1, "：生存曲线")));
        assert_eq!(numbered("附表2"), Some(("附表", 2, "")));
        // A panel belongs to a figure, and a title need not have a number.
        assert_eq!(numbered("Figure 2B"), None);
        assert_eq!(numbered("Figure legends"), None);
        assert_eq!(numbered("Survival"), None);
    }

    #[tokio::test]
    async fn what_conversations_made_is_offered_until_the_paper_uses_it() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"a,b");
        project
            .execute(
                "cell",
                "plot()",
                &["data/counts.csv"],
                &[
                    ("figures/a.pdf", b"pdf"),
                    ("figures/a.png", b"png"),
                    ("results/a.csv", b"1,2"),
                    ("notes.md", b"text"),
                    (".cache/b.png", b"scratch"),
                    ("figures/gone.png", b"gone"),
                ],
            )
            .await;
        std::fs::remove_file(project.root.join("figures/gone.png")).unwrap();

        let mut offered = project.offered().await;
        offered.sort_by(|a, b| a.name.cmp(&b.name));
        let listed: Vec<(&str, ResultKind, Vec<&str>)> = offered
            .iter()
            .map(|result| {
                (
                    result.name.as_str(),
                    result.kind,
                    result.paths.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        // The data it started from, notes and caches are not results, and
        // one figure in two formats is one figure, shown by its image.
        assert_eq!(
            listed,
            [
                ("a.csv", ResultKind::Table, vec!["results/a.csv"]),
                (
                    "a.png",
                    ResultKind::Figure,
                    vec!["figures/a.png", "figures/a.pdf"]
                ),
            ]
        );
        assert_eq!(offered[1].session_id.as_deref(), Some("f"));

        project
            .place(&["figures/a.png", "figures/a.pdf"], Place::default())
            .await;
        project.place(&["results/a.csv"], Place::default()).await;
        assert_eq!(project.titles().await, ["Figure 1", "Table 1"]);
        assert!(project.offered().await.is_empty());
    }

    #[tokio::test]
    async fn a_result_only_a_run_has_kept_is_offered_by_its_artifact() {
        let project = Project::new().await;
        project
            .store
            .create_run(&RunRecord::new("run", "p", "local", "Fit", "command"))
            .await
            .unwrap();
        project
            .store
            .save_artifact_version(&ArtifactVersionDraft {
                version_id: None,
                artifact_id: "harvested".into(),
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: "fit.png".into(),
                content_type: "image/png".into(),
                storage_path: "snapshots/fit.png".into(),
                logical_key: Some("run-output:fit".into()),
                size_bytes: Some(8),
                checksum: Some("a".repeat(64)),
                producing_run_id: Some("run".into()),
                env_snapshot_hash: None,
                materialization: wisp_store::ArtifactMaterialization::Snapshot,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap();
        let offered = project.offered().await;
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].artifact_id.as_deref(), Some("harvested"));
        assert_eq!(offered[0].run_title.as_deref(), Some("Fit"));
        assert!(offered[0].paths.is_empty());
        place_result(
            &project.store,
            &project.root,
            "draft",
            &[],
            Some("harvested"),
            &Place::default(),
        )
        .await
        .unwrap();
        assert_eq!(project.titles().await, ["Figure 1"]);
        assert!(project.offered().await.is_empty());
    }

    #[tokio::test]
    async fn a_figure_made_again_is_noticed_and_replaced_in_place() {
        let project = Project::new().await;
        project
            .execute("one", "plot(1)", &[], &[("figures/a.png", b"first")])
            .await;
        let item = project.place(&["figures/a.png"], Place::default()).await;
        assert_eq!(
            project.states().await,
            [("figures/a.png".into(), FileState::Current)]
        );

        // The same size, so only the content tells.
        project
            .execute("two", "plot(2)", &[], &[("figures/a.png", b"again")])
            .await;
        assert_eq!(
            project.states().await,
            [("figures/a.png".into(), FileState::Changed)]
        );
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        refresh_evidence(&project.store, &project.root, &bindings[0])
            .await
            .unwrap();
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].item_id.as_deref(), Some(item.as_str()));
        assert_eq!(
            project.states().await,
            [("figures/a.png".into(), FileState::Current)]
        );
        // The new content is traced to the code that made it, not the first.
        let summary =
            wisp_store::publication_lineage::lineage_summary(&project.store, &bindings[0])
                .await
                .unwrap();
        assert_eq!(summary.producing_execution_id.as_deref(), Some("two"));

        std::fs::remove_file(project.root.join("figures/a.png")).unwrap();
        assert_eq!(
            project.states().await,
            [("figures/a.png".into(), FileState::Missing)]
        );
    }

    #[tokio::test]
    async fn a_figure_whose_inputs_changed_may_have_to_be_made_again() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"1,2");
        project.write("plot.R", b"plot(x)");
        let read = ["data/counts.csv", "plot.R"];
        let figures: [(&str, &[u8]); 2] = [("figures/a.png", b"png"), ("figures/a.pdf", b"pdf")];
        project
            .execute("one", "Rscript plot.R data/counts.csv", &read, &figures)
            .await;
        project
            .place(&["figures/a.png", "figures/a.pdf"], Place::default())
            .await;
        let unchanged: Vec<String> = Vec::new();
        assert_eq!(project.changed_inputs("figures/a.png").await, unchanged);

        // The same size, so only the content tells.
        project.write("data/counts.csv", b"3,4");
        for path in ["figures/a.png", "figures/a.pdf"] {
            assert_eq!(project.changed_inputs(path).await, ["data/counts.csv"]);
        }
        project.write("plot.R", b"plot(x, col = 2)");
        assert_eq!(project.changed_inputs("figures/a.png").await, read);
        // An input put back as it was is no longer a reason, and neither is
        // one that was cleared away.
        project.write("data/counts.csv", b"1,2");
        assert_eq!(project.changed_inputs("figures/a.png").await, ["plot.R"]);
        std::fs::remove_file(project.root.join("data/counts.csv")).unwrap();
        assert_eq!(project.changed_inputs("figures/a.png").await, ["plot.R"]);

        // Run again with the new script: one format came out the same, the
        // other has newer content to take instead.
        project
            .execute(
                "two",
                "Rscript plot.R",
                &["plot.R"],
                &[("figures/a.png", b"png"), ("figures/a.pdf", b"PDF")],
            )
            .await;
        assert_eq!(
            project.states().await,
            [
                ("figures/a.pdf".into(), FileState::Changed),
                ("figures/a.png".into(), FileState::Current),
            ]
        );
        for path in ["figures/a.png", "figures/a.pdf"] {
            assert_eq!(project.changed_inputs(path).await, unchanged);
        }
    }

    #[tokio::test]
    async fn data_only_the_script_names_counts_as_an_input() {
        let project = Project::new().await;
        project.write("counts.csv", b"1,2");
        project.write("old.csv", b"1,2");
        project.write(
            "plot.R",
            b"x <- read.csv('counts.csv')  # was old.csv\nggsave('a.png', plot(x))",
        );
        let command = "Rscript plot.R";
        let capture =
            wisp_core::provenance::Capture::begin(&project.root, Some("f"), command).await;
        project.write("a.png", b"png");
        let record = capture.finish("shell", "", true, &[]).await.unwrap();
        let read: Vec<&str> = record.files_read.iter().map(String::as_str).collect();
        project
            .execute("one", command, &read, &[("a.png", b"png")])
            .await;
        project.place(&["a.png"], Place::default()).await;
        assert_eq!(project.changed_inputs("a.png").await, Vec::<String>::new());

        project.write("old.csv", b"3,4");
        assert_eq!(project.changed_inputs("a.png").await, Vec::<String>::new());
        project.write("counts.csv", b"3,4");
        assert_eq!(project.changed_inputs("a.png").await, ["counts.csv"]);
    }

    #[tokio::test]
    async fn an_attachment_the_code_read_counts_as_an_input() {
        let project = Project::new().await;
        project.write("uploads/counts.csv", b"1,2");
        project.write("uploads/other.csv", b"1,2");
        let code = "plot(read.csv('uploads/counts.csv'))";
        let capture = wisp_core::provenance::Capture::begin(&project.root, Some("f"), code).await;
        project.write("a.png", b"png");
        let record = capture.finish("r", "", true, &[]).await.unwrap();
        let read: Vec<&str> = record.files_read.iter().map(String::as_str).collect();
        project
            .execute("one", code, &read, &[("a.png", b"png")])
            .await;
        project.place(&["a.png"], Place::default()).await;

        project.write("uploads/other.csv", b"3,4");
        assert_eq!(project.changed_inputs("a.png").await, Vec::<String>::new());
        project.write("uploads/counts.csv", b"3,4");
        assert_eq!(
            project.changed_inputs("a.png").await,
            ["uploads/counts.csv"]
        );
    }

    #[tokio::test]
    async fn a_run_s_figure_is_compared_with_the_inputs_the_run_was_given() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"1,2");
        project.write("figures/fit.png", b"png");
        let input = register_file(
            &project.store,
            &StateScope::mainline("p"),
            Some("f"),
            &project.root,
            "data/counts.csv",
        )
        .await
        .unwrap();
        project
            .store
            .create_run(&RunRecord::new("run", "p", "local", "Fit", "command"))
            .await
            .unwrap();
        project
            .store
            .save_run_input(&wisp_store::RunInput {
                id: "input".into(),
                run_id: "run".into(),
                artifact_version_id: Some(input.version_id),
                external_resource_id: None,
                source_ref: "data/counts.csv".into(),
                role: "input".into(),
                required: true,
                basis: wisp_store::LineageBasis::Declared,
                confidence: wisp_store::LineageConfidence::Exact,
                created_at: 1,
            })
            .await
            .unwrap();
        let captured = capture_file(
            &project.root,
            &project.root.join("figures/fit.png"),
            SnapshotPolicy::Always,
        )
        .unwrap();
        project
            .store
            .save_artifact_version(&ArtifactVersionDraft {
                version_id: None,
                artifact_id: wisp_store::logical_artifact_id("p", "path:figures/fit.png"),
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: "fit.png".into(),
                content_type: "image/png".into(),
                storage_path: captured.storage_path,
                logical_key: Some("path:figures/fit.png".into()),
                size_bytes: Some(3),
                checksum: Some(captured.checksum),
                producing_run_id: Some("run".into()),
                env_snapshot_hash: None,
                materialization: captured.materialization,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap();
        project.place(&["figures/fit.png"], Place::default()).await;
        let unchanged: Vec<String> = Vec::new();
        assert_eq!(project.changed_inputs("figures/fit.png").await, unchanged);
        project.write("data/counts.csv", b"3,4");
        assert_eq!(
            project.changed_inputs("figures/fit.png").await,
            ["data/counts.csv"]
        );
    }

    #[test]
    fn only_calls_that_leave_a_result_keep_what_they_read() {
        let root = std::env::temp_dir().join(format!("wisp_inputs_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        for name in ["a.png", "counts.csv", "model.rds"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        let paths = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let names = |files: &[ExecutionFile]| -> Vec<String> {
            files.iter().map(|file| file.path.clone()).collect()
        };
        let read = paths(&["counts.csv", "gone.csv", "a.png"]);
        let drawn = execution_outputs::measure(&root, &paths(&["a.png"]), &read);
        assert_eq!(names(&drawn.outputs), ["a.png"]);
        assert_eq!(names(&drawn.inputs), ["counts.csv"]);
        let fitted = execution_outputs::measure(&root, &paths(&["model.rds"]), &read);
        assert!(fitted.outputs.is_empty() && fitted.inputs.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn one_file_registered_under_two_keys_is_one_result() {
        let project = Project::new().await;
        project.write("figures/a.png", b"png");
        let captured = capture_file(
            &project.root,
            &project.root.join("figures/a.png"),
            SnapshotPolicy::Always,
        )
        .unwrap();
        // A reply that links a file registers it as `source:…`.
        let linked = project
            .store
            .save_artifact_version(&ArtifactVersionDraft {
                version_id: None,
                artifact_id: "linked".into(),
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: "a.png".into(),
                content_type: "image/png".into(),
                storage_path: captured.storage_path,
                logical_key: Some("source:figures/a.png".into()),
                size_bytes: Some(3),
                checksum: Some(captured.checksum),
                producing_run_id: None,
                env_snapshot_hash: None,
                materialization: captured.materialization,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap();
        let file = register_file(
            &project.store,
            &StateScope::mainline("p"),
            None,
            &project.root,
            "figures/a.png",
        )
        .await
        .unwrap();
        assert!(!file.registered);
        assert_eq!(file.version_id, linked);

        project.place(&["figures/a.png"], Place::default()).await;
        assert!(project.offered().await.is_empty());
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_read_leaves_no_empty_figure() {
        let project = Project::new().await;
        project.write("figures/a.png", b"png");
        let paths = ["figures/a.png".to_owned(), "figures/gone.pdf".to_owned()];
        assert!(place_result(
            &project.store,
            &project.root,
            "draft",
            &paths,
            None,
            &Place::default()
        )
        .await
        .is_err());
        assert!(project.titles().await.is_empty());
    }

    #[tokio::test]
    async fn numbers_follow_the_order_when_figures_move_or_leave() {
        let project = Project::new().await;
        let mut ids = Vec::new();
        for name in ["a", "b", "c"] {
            let path = format!("figures/{name}.png");
            project.write(&path, name.as_bytes());
            ids.push(project.place(&[&path], Place::default()).await);
        }
        rename_item(&project.store, &ids[2], "draft", " Figure 3. Survival ")
            .await
            .unwrap();
        assert!(rename_item(&project.store, &ids[2], "draft", "  ")
            .await
            .is_err());

        move_item(&project.store, &ids[2], "draft", true)
            .await
            .unwrap();
        assert_eq!(
            project.titles().await,
            ["Figure 1", "Figure 2. Survival", "Figure 3"]
        );
        // At the end there is nowhere to go.
        move_item(&project.store, &ids[0], "draft", true)
            .await
            .unwrap();
        remove_item(&project.store, &ids[0], "draft").await.unwrap();
        assert_eq!(project.titles().await, ["Figure 1. Survival", "Figure 2"]);
        assert_eq!(
            project
                .store
                .list_evidence_bindings("draft")
                .await
                .unwrap()
                .len(),
            2
        );
        assert!(project.root.join("figures/a.png").is_file());

        project.write("tables/s.csv", b"1");
        project
            .place(
                &["tables/s.csv"],
                Place {
                    kind: Some(PublicationItemKind::Supplement),
                    ..Place::default()
                },
            )
            .await;
        assert_eq!(
            project.titles().await,
            ["Figure 1. Survival", "Figure 2", "Table S1"]
        );
    }
}
