//! Project-scoped Publication Workspace commands.

use crate::publication_reproduction::{
    effective_capability, verify_publication_revision as run_publication_verification,
    ReproductionComparisonRequest,
};
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::State;
use wisp_dto::{
    PaperExportInfo, PaperExportIssue, PaperResultInfo, PaperResultsInfo,
    PublicationEvidenceFileInfo,
};
use wisp_runs::paper_derivation::{self, ItemDerivation};
use wisp_runs::paper_results;
use wisp_store::publication_lineage::{lineage_summary, PublicationLineageSummary};
use wisp_store::{
    CapsuleBuild, EvidenceBinding, EvidenceBindingDraft, EvidenceReview, EvidenceSelectionState,
    EvidenceSourceKind, EvidenceSupersession, EvidenceVisibility, Publication,
    PublicationEvidenceDrift, PublicationItem, PublicationItemKind, PublicationItemLink,
    PublicationReadiness, PublicationReadinessFinding, PublicationRevision,
    PublicationRevisionState, PublicationWaiver, ReproductionResult, ReproductionRun, Store,
};

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PublicationWorkspace {
    pub publications: Vec<Publication>,
    pub publication: Option<Publication>,
    pub revisions: Vec<PublicationRevision>,
    pub revision: Option<PublicationRevision>,
    pub items: Vec<PublicationItem>,
    pub item_links: Vec<PublicationItemLink>,
    pub bindings: Vec<EvidenceBinding>,
    pub reviews: Vec<EvidenceReview>,
    pub supersessions: Vec<EvidenceSupersession>,
    pub waivers: Vec<PublicationWaiver>,
    pub readiness: Option<PublicationReadiness>,
    pub drift: Vec<PublicationEvidenceDrift>,
    pub lineage: Vec<PublicationLineageSummary>,
    pub evidence_files: Vec<PublicationEvidenceFileInfo>,
    /// How each figure and table was derived, where that was checked.
    pub derivations: Vec<ItemDerivation>,
    pub capsule_builds: Vec<CapsuleBuild>,
    pub effective_capability_level: Option<String>,
    pub reproduction_runs: Vec<ReproductionRun>,
    pub reproduction_results: Vec<ReproductionResult>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceSourceKind {
    Artifact,
    ArtifactVersion,
    /// A file in the project folder, by its path.
    File,
    Run,
    ExecutionLog,
    MessageSpan,
    ToolCall,
    CodeCell,
    ExternalResource,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatePublicationInput {
    title: String,
    #[serde(default)]
    description: String,
    revision_label: String,
}

impl CreatePublicationInput {
    pub(crate) fn new(title: String, description: String, revision_label: String) -> Self {
        Self {
            title,
            description,
            revision_label,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavePublicationItemInput {
    id: Option<String>,
    revision_id: String,
    parent_item_id: Option<String>,
    kind: PublicationItemKind,
    title: String,
    #[serde(default)]
    content: String,
    ordinal: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BindPublicationEvidenceInput {
    revision_id: String,
    item_id: Option<String>,
    /// Start a new figure or table for the result instead.
    #[serde(default)]
    new_item: bool,
    source_kind: WorkspaceSourceKind,
    source_id: String,
    #[serde(default)]
    purpose: String,
    supported_claim_item_id: Option<String>,
    selection_state: EvidenceSelectionState,
    visibility: EvidenceVisibility,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateEvidenceBindingInput {
    binding_id: String,
    selection_state: EvidenceSelectionState,
    visibility: EvidenceVisibility,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavePublicationWaiverInput {
    revision_id: String,
    finding_code: String,
    author: String,
    reason: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VerifyPublicationRevisionInput {
    revision_id: String,
    source_run_id: String,
    #[serde(default)]
    comparisons: Vec<ReproductionComparisonRequest>,
}

pub(crate) async fn revision_project(store: &Store, revision_id: &str) -> anyhow::Result<String> {
    let revision = store
        .get_publication_revision(revision_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Publication revision not found"))?;
    let publication = store
        .get_publication(&revision.publication_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Publication not found"))?;
    Ok(publication.project_id)
}

pub(crate) async fn validate_publication_revision(
    state: &AppState,
    window_label: &str,
    revision_id: &str,
) -> Result<(), String> {
    let project = publication_mainline_project(state, window_label).await?;
    if revision_project(&state.store, revision_id)
        .await
        .map_err(|e| e.to_string())?
        != project.id
    {
        return Err("Publication revision does not belong to the active project".into());
    }
    Ok(())
}

fn readiness_from_report(
    report: wisp_store::PublicationReadinessReport,
) -> anyhow::Result<PublicationReadiness> {
    let blockers = serde_json::from_str::<Vec<PublicationReadinessFinding>>(&report.blockers_json)?;
    let warnings = serde_json::from_str::<Vec<PublicationReadinessFinding>>(&report.warnings_json)?;
    let omissions =
        serde_json::from_str::<Vec<PublicationReadinessFinding>>(&report.omissions_json)?;
    let can_freeze = blockers.iter().all(|finding| finding.waived);
    Ok(PublicationReadiness {
        revision_id: report.revision_id,
        target_visibility: report.target_visibility,
        capability_level: report.capability_level,
        blockers,
        warnings,
        omissions,
        manifest_json: report.manifest_json,
        manifest_sha256: report.manifest_sha256,
        can_freeze,
    })
}

async fn publication_mainline_project(
    state: &AppState,
    window_label: &str,
) -> Result<crate::ActiveProject, String> {
    let (project, scope) =
        crate::exploration_commands::working_project_for_active_frame(state, window_label).await?;
    if matches!(scope, wisp_store::StateScope::Exploration { .. }) {
        return Err(
            "exploration_project_mutation_blocked: Publication Workspace is unavailable inside an exploration."
                .into(),
        );
    }
    Ok(project)
}

async fn writable_publication_mainline_project(
    state: &AppState,
    window_label: &str,
) -> Result<(crate::ActiveProject, tokio::sync::OwnedRwLockReadGuard<()>), String> {
    let project = publication_mainline_project(state, window_label).await?;
    let activity = state.begin_project_activity(&project.id)?;
    crate::exploration_commands::require_writable_scope(
        &state.store,
        &wisp_store::StateScope::mainline(project.id.clone()),
    )
    .await?;
    Ok((project, activity))
}

/// What an item keeps beside its title and text, such as its derivation, so
/// that saving the outline does not drop it.
pub(crate) async fn kept_item_metadata(
    store: &Store,
    revision_id: &str,
    item_id: Option<&str>,
) -> anyhow::Result<String> {
    let Some(item_id) = item_id.filter(|id| !id.is_empty()) else {
        return Ok("{}".into());
    };
    Ok(store
        .list_publication_items(revision_id)
        .await?
        .into_iter()
        .find(|item| item.id == item_id)
        .map_or_else(|| "{}".into(), |item| item.metadata_json))
}

async fn project_folder(store: &Store, project_id: &str) -> anyhow::Result<PathBuf> {
    let (_, folder) = store
        .get_project(project_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
    Ok(PathBuf::from(folder))
}

pub(crate) async fn publication_workspace(
    store: &Store,
    project_id: &str,
    publication_id: Option<&str>,
    revision_id: Option<&str>,
) -> anyhow::Result<PublicationWorkspace> {
    let publications = store.list_publications(project_id).await?;
    let explicit_revision = match revision_id {
        Some(id) => Some(
            store
                .get_publication_revision(id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Publication revision not found"))?,
        ),
        None => None,
    };
    let selected_publication_id = explicit_revision
        .as_ref()
        .map(|revision| revision.publication_id.as_str())
        .or(publication_id)
        .or_else(|| {
            publications
                .first()
                .map(|publication| publication.id.as_str())
        });
    let publication = selected_publication_id
        .and_then(|id| publications.iter().find(|publication| publication.id == id))
        .cloned();
    if selected_publication_id.is_some() && publication.is_none() {
        anyhow::bail!("Publication does not belong to the active project");
    }
    if let (Some(requested), Some(selected)) = (publication_id, publication.as_ref()) {
        if requested != selected.id {
            anyhow::bail!("Publication revision does not belong to the selected Publication");
        }
    }

    let revisions = match publication.as_ref() {
        Some(publication) => store.list_publication_revisions(&publication.id).await?,
        None => Vec::new(),
    };
    let revision = explicit_revision
        .or_else(|| revisions.first().cloned())
        .filter(|selected| {
            publication
                .as_ref()
                .is_some_and(|publication| selected.publication_id == publication.id)
        });
    if revision_id.is_some() && revision.is_none() {
        anyhow::bail!("Publication revision does not belong to the selected Publication");
    }

    let Some(revision) = revision else {
        return Ok(PublicationWorkspace {
            publications,
            publication,
            revisions,
            revision: None,
            items: Vec::new(),
            item_links: Vec::new(),
            bindings: Vec::new(),
            reviews: Vec::new(),
            supersessions: Vec::new(),
            waivers: Vec::new(),
            readiness: None,
            drift: Vec::new(),
            lineage: Vec::new(),
            evidence_files: Vec::new(),
            derivations: Vec::new(),
            capsule_builds: Vec::new(),
            effective_capability_level: None,
            reproduction_runs: Vec::new(),
            reproduction_results: Vec::new(),
        });
    };

    let items = store.list_publication_items(&revision.id).await?;
    let item_links = store.list_publication_item_links(&revision.id).await?;
    let bindings = store.list_evidence_bindings(&revision.id).await?;
    let mut reviews = Vec::new();
    let mut lineage = Vec::with_capacity(bindings.len());
    for binding in &bindings {
        reviews.extend(store.list_evidence_reviews(&binding.id).await?);
        lineage.push(lineage_summary(store, binding).await?);
    }
    let supersessions = store.list_evidence_supersessions(&revision.id).await?;
    let waivers = store.list_publication_waivers(&revision.id).await?;
    let readiness = store
        .get_publication_readiness_report(&revision.id)
        .await?
        .map(readiness_from_report)
        .transpose()?;
    let drift = store.list_publication_evidence_drift(&revision.id).await?;
    let evidence_files = if revision.state == PublicationRevisionState::Draft {
        paper_results::evidence_files(store, &project_folder(store, project_id).await?, &bindings)
            .await?
            .into_iter()
            .map(|file| PublicationEvidenceFileInfo {
                binding_id: file.binding_id,
                path: file.path,
                state: file.state.as_str().into(),
                changed_inputs: file.changed_inputs,
            })
            .collect()
    } else {
        Vec::new()
    };
    let derivations = paper_derivation::of_items(&items, &bindings);
    let capsule_builds = store.list_capsule_builds(&revision.id).await?;
    let reproduction_runs = store.list_reproduction_runs(&revision.id).await?;
    let mut reproduction_results = Vec::new();
    for reproduction in &reproduction_runs {
        reproduction_results.extend(store.list_reproduction_results(&reproduction.id).await?);
    }
    let effective_capability_level = Some(
        effective_capability(
            revision.capability_level,
            revision.manifest_json.as_deref(),
            &reproduction_runs,
        )
        .as_str()
        .to_string(),
    );

    Ok(PublicationWorkspace {
        publications,
        publication,
        revisions,
        revision: Some(revision),
        items,
        item_links,
        bindings,
        reviews,
        supersessions,
        waivers,
        readiness,
        drift,
        lineage,
        evidence_files,
        derivations,
        capsule_builds,
        effective_capability_level,
        reproduction_runs,
        reproduction_results,
    })
}

pub(crate) async fn create_publication(
    store: &Store,
    project_id: &str,
    input: &CreatePublicationInput,
) -> anyhow::Result<PublicationRevision> {
    let publication_id = uuid::Uuid::new_v4().to_string();
    store
        .create_publication(
            &publication_id,
            project_id,
            &input.title,
            &input.description,
        )
        .await?;
    let revision_id = uuid::Uuid::new_v4().to_string();
    match store
        .create_publication_revision(&revision_id, &publication_id, None, &input.revision_label)
        .await
    {
        Ok(revision) => Ok(revision),
        Err(error) => {
            let _ = store.delete_publication(&publication_id).await;
            Err(error)
        }
    }
}

pub(crate) async fn bind_evidence(
    store: &Store,
    project_id: &str,
    input: &BindPublicationEvidenceInput,
) -> anyhow::Result<EvidenceBinding> {
    if revision_project(store, &input.revision_id).await? != project_id {
        anyhow::bail!("Publication revision does not belong to the active project");
    }
    let (source_kind, source_id) = match input.source_kind {
        // The store validates project ownership while resolving this exact ID.
        WorkspaceSourceKind::ArtifactVersion => {
            (EvidenceSourceKind::ArtifactVersion, input.source_id.clone())
        }
        WorkspaceSourceKind::Artifact => {
            let context = store
                .get_latest_artifact_version_context(&input.source_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Artifact has no exact version to bind"))?;
            if context.project_id != project_id {
                anyhow::bail!("Artifact does not belong to the active project");
            }
            (EvidenceSourceKind::ArtifactVersion, context.version.id)
        }
        WorkspaceSourceKind::File => {
            let file = paper_results::register_file(
                store,
                &wisp_store::StateScope::mainline(project_id.to_owned()),
                None,
                &project_folder(store, project_id).await?,
                &input.source_id,
            )
            .await?;
            (EvidenceSourceKind::ArtifactVersion, file.version_id)
        }
        WorkspaceSourceKind::Run => {
            let run = store
                .get_run(&input.source_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Run not found"))?;
            if run.project_id != project_id {
                anyhow::bail!("Run does not belong to the active project");
            }
            (EvidenceSourceKind::Run, run.id)
        }
        WorkspaceSourceKind::ExecutionLog => {
            (EvidenceSourceKind::ExecutionLog, input.source_id.clone())
        }
        WorkspaceSourceKind::MessageSpan => {
            (EvidenceSourceKind::MessageSpan, input.source_id.clone())
        }
        WorkspaceSourceKind::ToolCall => (EvidenceSourceKind::ToolCall, input.source_id.clone()),
        WorkspaceSourceKind::CodeCell => (EvidenceSourceKind::CodeCell, input.source_id.clone()),
        WorkspaceSourceKind::ExternalResource => (
            EvidenceSourceKind::ExternalResource,
            input.source_id.clone(),
        ),
    };
    let item_id = if input.new_item {
        let file = match source_kind {
            EvidenceSourceKind::ArtifactVersion => store
                .get_artifact_version_context(&source_id)
                .await?
                .map(|found| found.filename),
            _ => None,
        };
        let file =
            file.ok_or_else(|| anyhow::anyhow!("Only a file can start a figure or table"))?;
        Some(paper_results::add_item(store, &input.revision_id, &file, None, None).await?)
    } else {
        input.item_id.clone().filter(|id| !id.is_empty())
    };
    let added = input.new_item.then(|| item_id.clone()).flatten();
    let bound = store
        .save_evidence_binding(&EvidenceBindingDraft {
            id: uuid::Uuid::new_v4().to_string(),
            revision_id: input.revision_id.clone(),
            item_id,
            source_kind,
            source_id,
            purpose: input.purpose.clone(),
            supported_claim_item_id: input
                .supported_claim_item_id
                .clone()
                .filter(|id| !id.is_empty()),
            selection_state: input.selection_state,
            visibility: input.visibility,
        })
        .await;
    if let (Err(_), Some(added)) = (&bound, added) {
        // Nothing was put into it.
        store.delete_publication_item(&added).await.ok();
    }
    bound
}

#[tauri::command]
pub(super) async fn get_publication_workspace(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    publication_id: Option<String>,
    revision_id: Option<String>,
) -> Result<PublicationWorkspace, String> {
    let project = publication_mainline_project(&state, window.label()).await?;
    publication_workspace(
        &state.store,
        &project.id,
        publication_id.as_deref(),
        revision_id.as_deref(),
    )
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn create_publication_workspace(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: CreatePublicationInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    let revision = create_publication(&state.store, &project.id, &input)
        .await
        .map_err(|error| error.to_string())?;
    publication_workspace(&state.store, &project.id, None, Some(&revision.id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn save_publication_item(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: SavePublicationItemInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    if revision_project(&state.store, &input.revision_id)
        .await
        .map_err(|error| error.to_string())?
        != project.id
    {
        return Err("Publication revision does not belong to the active project".into());
    }
    let metadata_json = kept_item_metadata(&state.store, &input.revision_id, input.id.as_deref())
        .await
        .map_err(|error| error.to_string())?;
    state
        .store
        .save_publication_item(&PublicationItem {
            id: input
                .id
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            revision_id: input.revision_id.clone(),
            parent_item_id: input.parent_item_id.filter(|id| !id.is_empty()),
            kind: input.kind,
            title: input.title,
            content: input.content,
            ordinal: input.ordinal,
            metadata_json,
            created_at: 0,
            updated_at: 0,
        })
        .await
        .map_err(|error| error.to_string())?;
    publication_workspace(&state.store, &project.id, None, Some(&input.revision_id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn bind_publication_evidence(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: BindPublicationEvidenceInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    bind_evidence(&state.store, &project.id, &input)
        .await
        .map_err(|error| error.to_string())?;
    publication_workspace(&state.store, &project.id, None, Some(&input.revision_id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn update_publication_evidence_binding(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: UpdateEvidenceBindingInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    let binding = state
        .store
        .get_evidence_binding(&input.binding_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Evidence binding not found".to_string())?;
    if revision_project(&state.store, &binding.revision_id)
        .await
        .map_err(|error| error.to_string())?
        != project.id
    {
        return Err("Evidence binding does not belong to the active project".into());
    }
    state
        .store
        .update_evidence_binding_selection(
            &input.binding_id,
            input.selection_state,
            input.visibility,
        )
        .await
        .map_err(|error| error.to_string())?;
    publication_workspace(&state.store, &project.id, None, Some(&binding.revision_id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn clone_publication_revision(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    revision_id: String,
    label: String,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    if revision_project(&state.store, &revision_id)
        .await
        .map_err(|error| error.to_string())?
        != project.id
    {
        return Err("Publication revision does not belong to the active project".into());
    }
    let revision = state
        .store
        .clone_publication_revision(&revision_id, &uuid::Uuid::new_v4().to_string(), &label)
        .await
        .map_err(|error| error.to_string())?;
    publication_workspace(&state.store, &project.id, None, Some(&revision.id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn save_publication_waiver(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: SavePublicationWaiverInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    if revision_project(&state.store, &input.revision_id)
        .await
        .map_err(|error| error.to_string())?
        != project.id
    {
        return Err("Publication revision does not belong to the active project".into());
    }
    state
        .store
        .save_publication_waiver(&PublicationWaiver {
            id: uuid::Uuid::new_v4().to_string(),
            revision_id: input.revision_id.clone(),
            finding_code: input.finding_code,
            author: input.author,
            reason: input.reason,
            created_at: 0,
        })
        .await
        .map_err(|error| error.to_string())?;
    publication_workspace(&state.store, &project.id, None, Some(&input.revision_id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn verify_publication_revision(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: VerifyPublicationRevisionInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    if revision_project(&state.store, &input.revision_id)
        .await
        .map_err(|error| error.to_string())?
        != project.id
    {
        return Err("Publication revision does not belong to the active project".into());
    }
    run_publication_verification(
        &state.store,
        &input.revision_id,
        &input.source_run_id,
        &input.comparisons,
    )
    .await?;
    publication_workspace(&state.store, &project.id, None, Some(&input.revision_id))
        .await
        .map_err(|error| error.to_string())
}

/// Refuses a version of another project's paper.
async fn own_revision(store: &Store, revision_id: &str, project_id: &str) -> Result<(), String> {
    match revision_project(store, revision_id).await {
        Ok(owner) if owner == project_id => Ok(()),
        Ok(_) => Err("Publication revision does not belong to the active project".into()),
        Err(error) => Err(error.to_string()),
    }
}

/// The project's figures and tables that the paper does not use yet.
#[tauri::command]
pub(super) async fn list_paper_results(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    revision_id: Option<String>,
) -> Result<PaperResultsInfo, String> {
    let project = publication_mainline_project(&state, window.label()).await?;
    if let Some(revision) = revision_id.as_deref() {
        own_revision(&state.store, revision, &project.id).await?;
    }
    paper_results_info(&state.store, &project.id, revision_id.as_deref())
        .await
        .map_err(|error| error.to_string())
}

async fn paper_results_info(
    store: &Store,
    project_id: &str,
    revision_id: Option<&str>,
) -> anyhow::Result<PaperResultsInfo> {
    let root = project_folder(store, project_id).await?;
    let offered = paper_results::offered_results(store, project_id, &root, revision_id).await?;
    Ok(PaperResultsInfo {
        results: offered
            .results
            .into_iter()
            .map(|result| PaperResultInfo {
                name: result.name,
                kind: result.kind.as_str().into(),
                paths: result.paths,
                artifact_id: result.artifact_id,
                size_bytes: result.size_bytes,
                made_at: result.made_at,
                session_id: result.session_id,
                session_title: result.session_title,
                run_title: result.run_title,
            })
            .collect(),
        more: offered.more,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlacePaperResultInput {
    revision_id: String,
    #[serde(default)]
    paths: Vec<String>,
    artifact_id: Option<String>,
    /// The figure or table to add it to; a new one when unset.
    item_id: Option<String>,
    kind: Option<PublicationItemKind>,
    title: Option<String>,
}

/// Puts a result into the paper, as a new figure or table or into one that
/// is there.
#[tauri::command]
pub(super) async fn place_paper_result(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: PlacePaperResultInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    own_revision(&state.store, &input.revision_id, &project.id).await?;
    place_result(&state.store, &project.id, &input)
        .await
        .map_err(|error| error.to_string())
}

async fn place_result(
    store: &Store,
    project_id: &str,
    input: &PlacePaperResultInput,
) -> anyhow::Result<PublicationWorkspace> {
    paper_results::place_result(
        store,
        &project_folder(store, project_id).await?,
        &input.revision_id,
        &input.paths,
        input.artifact_id.as_deref().filter(|id| !id.is_empty()),
        &paper_results::Place {
            item_id: input.item_id.clone().filter(|id| !id.is_empty()),
            kind: input.kind,
            title: input.title.clone(),
        },
    )
    .await?;
    publication_workspace(store, project_id, None, Some(&input.revision_id)).await
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PaperItemChange {
    Rename,
    MoveUp,
    MoveDown,
    Remove,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangePaperItemInput {
    revision_id: String,
    item_id: String,
    change: PaperItemChange,
    #[serde(default)]
    title: String,
}

#[tauri::command]
pub(super) async fn change_paper_item(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    input: ChangePaperItemInput,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    own_revision(&state.store, &input.revision_id, &project.id).await?;
    let (store, item, revision) = (&state.store, &input.item_id, &input.revision_id);
    match input.change {
        PaperItemChange::Rename => {
            paper_results::rename_item(store, item, revision, &input.title).await
        }
        PaperItemChange::MoveUp => paper_results::move_item(store, item, revision, true).await,
        PaperItemChange::MoveDown => paper_results::move_item(store, item, revision, false).await,
        PaperItemChange::Remove => paper_results::remove_item(store, item, revision).await,
    }
    .map_err(|error| error.to_string())?;
    publication_workspace(store, &project.id, None, Some(revision))
        .await
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PaperEvidenceChange {
    /// Take the file at the content it has now.
    Refresh,
    Remove,
}

#[tauri::command]
pub(super) async fn change_paper_evidence(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    binding_id: String,
    change: PaperEvidenceChange,
) -> Result<PublicationWorkspace, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    let store = &state.store;
    let binding = store
        .get_evidence_binding(&binding_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Evidence binding not found".to_string())?;
    own_revision(store, &binding.revision_id, &project.id).await?;
    match change {
        PaperEvidenceChange::Refresh => {
            paper_results::refresh_evidence(store, &project.root, &binding).await
        }
        PaperEvidenceChange::Remove => store.delete_evidence_binding(&binding.id).await,
    }
    .map_err(|error| error.to_string())?;
    publication_workspace(store, &project.id, None, Some(&binding.revision_id))
        .await
        .map_err(|error| error.to_string())
}

/// Checks how these figures and tables of a draft were derived, against the
/// records as they are now, and returns the derivations of the whole version.
/// Nothing new is stated: what the assistant said in an earlier check stands.
#[tauri::command]
pub(super) async fn check_paper_derivations(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    revision_id: String,
    item_ids: Vec<String>,
) -> Result<Vec<ItemDerivation>, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    own_revision(&state.store, &revision_id, &project.id).await?;
    paper_derivation::recheck(
        &state.store,
        &project.id,
        &project.root,
        &revision_id,
        &item_ids,
    )
    .await
    .map_err(|error| error.to_string())
}

/// Records that the researcher confirms a starting point of a draft item's
/// derivation or a point the assistant raised, or takes that back. A command
/// of the page and no tool: the assistant cannot confirm what it stated.
#[tauri::command]
pub(super) async fn confirm_paper_derivation_point(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    revision_id: String,
    item_id: String,
    point: paper_derivation::Point,
    confirmed: bool,
) -> Result<Vec<ItemDerivation>, String> {
    let (project, _activity) =
        writable_publication_mainline_project(&state, window.label()).await?;
    own_revision(&state.store, &revision_id, &project.id).await?;
    paper_derivation::confirm(&state.store, &revision_id, &item_id, &point, confirmed)
        .await
        .map_err(|error| error.to_string())
}

/// A hint with the figure or table whose gap it is about.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ItemHint {
    pub item_id: String,
    #[serde(flatten)]
    pub hint: paper_derivation::GapHint,
}

/// What the project's scripts, as they read now, suggest about the gaps of a
/// version's derivations. Nothing is written, and no level changes.
pub(crate) async fn derivation_hints(
    store: &Store,
    root: &std::path::Path,
    revision_id: &str,
) -> anyhow::Result<Vec<ItemHint>> {
    let items = store.list_publication_items(revision_id).await?;
    Ok(paper_derivation::hints_of_items(root, &items)
        .await
        .into_iter()
        .flat_map(|(item_id, hints)| {
            hints.into_iter().map(move |hint| ItemHint {
                item_id: item_id.clone(),
                hint,
            })
        })
        .collect())
}

#[tauri::command]
pub(super) async fn paper_derivation_hints(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    revision_id: String,
) -> Result<Vec<ItemHint>, String> {
    let project = publication_mainline_project(&state, window.label()).await?;
    own_revision(&state.store, &revision_id, &project.id).await?;
    derivation_hints(&state.store, &project.root, &revision_id)
        .await
        .map_err(|error| error.to_string())
}

/// Writes the paper's figures and tables, with their source data and code,
/// into a folder the person picks, and shows it. `None` when none was picked.
#[tauri::command]
pub(super) async fn export_paper(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    revision_id: String,
    chinese: bool,
) -> Result<Option<PaperExportInfo>, String> {
    use tauri_plugin_dialog::DialogExt;
    use tauri_plugin_opener::OpenerExt;
    let project = publication_mainline_project(&state, window.label()).await?;
    own_revision(&state.store, &revision_id, &project.id).await?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |folder| {
        let _ = sender.send(folder);
    });
    let Some(parent) = receiver
        .await
        .map_err(|error| error.to_string())?
        .map(|folder| folder.into_path().map_err(|error| error.to_string()))
        .transpose()?
    else {
        return Ok(None);
    };
    let exported = wisp_runs::paper_export::export_paper(
        &state.store,
        &project.root,
        &revision_id,
        &parent,
        if chinese {
            wisp_runs::paper_export::ExportLanguage::Chinese
        } else {
            wisp_runs::paper_export::ExportLanguage::English
        },
        crate::publication_freeze::capsule_security_violations,
    )
    .await
    .map_err(|error| error.to_string())?;
    // The files are written whether or not a file manager can show them.
    if let Err(error) = app.opener().reveal_item_in_dir(&exported.folder) {
        tracing::warn!("exported paper folder was not shown: {error}");
    }
    Ok(Some(PaperExportInfo {
        folder: exported.folder.to_string_lossy().into_owned(),
        items: exported.items,
        files: exported.files,
        issues: exported
            .issues
            .into_iter()
            .map(|issue| PaperExportIssue {
                kind: issue.kind.as_str().into(),
                item: issue.item,
                file: issue.file,
            })
            .collect(),
    }))
}

/// The conversation shown beside the project's paper: the one used before, or
/// a new one when there is none yet, it was deleted, or `fresh` asks for it.
async fn paper_conversation_id(
    store: &Store,
    project_id: &str,
    fresh: bool,
) -> Result<String, String> {
    let key = format!("paper_conversation:{project_id}");
    if !fresh {
        let kept = store
            .get_setting(&key)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(kept) = kept {
            let owner = store
                .live_frame_project_id(&kept)
                .await
                .map_err(|error| error.to_string())?;
            if owner.as_deref() == Some(project_id) {
                return Ok(kept);
            }
        }
    }
    let id = crate::create_session_frame(store, project_id).await?;
    store
        .set_setting(&key, &id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(id)
}

#[tauri::command]
pub(super) async fn paper_conversation(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    fresh: bool,
) -> Result<String, String> {
    let project = state.require_active(window.label())?;
    let _activity = state.begin_project_activity(&project.id)?;
    paper_conversation_id(&state.store, &project.id, fresh).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_store::{
        ArtifactCaptureTiming, ArtifactMaterialization, ArtifactVersionDraft, RunRecord, RunStatus,
    };

    async fn fixture(name: &str) -> (std::path::PathBuf, Store) {
        let root = std::env::temp_dir().join(format!(
            "wisp_publication_commands_{name}_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // These command tests exercise metadata, not database persistence. Keep
        // the database in memory so cleanup never removes an open SQLite file
        // on Windows; the project directory still validates path ownership.
        let store = Store::open(std::path::Path::new(":memory:")).await.unwrap();
        store
            .create_project("project", "Project", &root.to_string_lossy())
            .await
            .unwrap();
        store
            .create_frame("frame", "project", "OPERON", "model")
            .await
            .unwrap();
        (root, store)
    }

    async fn draft_revision(store: &Store) -> PublicationRevision {
        create_publication(
            store,
            "project",
            &CreatePublicationInput {
                title: "Paper".into(),
                description: String::new(),
                revision_label: "Submission".into(),
            },
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn artifact_binding_resolves_latest_version_once() {
        let (root, store) = fixture("artifact").await;
        let revision = draft_revision(&store).await;
        for (version_id, checksum) in [
            ("artifact-v1", "1".repeat(64)),
            ("artifact-v2", "2".repeat(64)),
        ] {
            store
                .save_artifact_version(&ArtifactVersionDraft {
                    version_id: Some(version_id.into()),
                    artifact_id: "artifact".into(),
                    project_id: "project".into(),
                    root_frame_id: "frame".into(),
                    filename: "figure.png".into(),
                    content_type: "image/png".into(),
                    storage_path: "figure.png".into(),
                    logical_key: Some("figure".into()),
                    size_bytes: Some(3),
                    checksum: Some(checksum),
                    producing_run_id: None,
                    env_snapshot_hash: None,
                    materialization: ArtifactMaterialization::Snapshot,
                    capture_timing: ArtifactCaptureTiming::AtCreation,
                })
                .await
                .unwrap();
        }

        let binding = bind_evidence(
            &store,
            "project",
            &BindPublicationEvidenceInput {
                revision_id: revision.id.clone(),
                new_item: false,
                item_id: None,
                source_kind: WorkspaceSourceKind::Artifact,
                source_id: "artifact".into(),
                purpose: "Figure 2B".into(),
                supported_claim_item_id: None,
                selection_state: EvidenceSelectionState::Selected,
                visibility: EvidenceVisibility::Public,
            },
        )
        .await
        .unwrap();

        assert_eq!(binding.source_id, "artifact-v2");
        assert_eq!(binding.artifact_version_id.as_deref(), Some("artifact-v2"));
        let workspace = publication_workspace(&store, "project", None, Some(&revision.id))
            .await
            .unwrap();
        assert_eq!(
            workspace.lineage[0].exact_version_id.as_deref(),
            Some("artifact-v2")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn run_binding_and_workspace_are_project_scoped() {
        let (root, store) = fixture("run").await;
        let revision = draft_revision(&store).await;
        store
            .create_run(&RunRecord {
                id: "run".into(),
                project_id: "project".into(),
                frame_id: Some("frame".into()),
                context_id: "local".into(),
                title: "Analysis".into(),
                kind: "command".into(),
                status: RunStatus::Succeeded,
                command: Some("python analysis.py".into()),
                script_path: None,
                input_refs_json: "[]".into(),
                output_specs_json: "[]".into(),
                created_at: 1,
                started_at: Some(1),
                ended_at: Some(2),
                exit_code: Some(0),
                stdout_tail: None,
                stderr_tail: None,
                remote_workdir: None,
                remote_handle_json: None,
                timeout_secs: None,
                last_polled_at: None,
                last_poll_error: None,
                progress_json: "{}".into(),
                env_snapshot_json: r#"{"python":"3.12"}"#.into(),
                harvested_at: None,
                cleaned_at: None,
                cleanup_error: None,
                logs_path: None,
            })
            .await
            .unwrap();
        let binding = bind_evidence(
            &store,
            "project",
            &BindPublicationEvidenceInput {
                revision_id: revision.id.clone(),
                new_item: false,
                item_id: None,
                source_kind: WorkspaceSourceKind::Run,
                source_id: "run".into(),
                purpose: "Methods".into(),
                supported_claim_item_id: None,
                selection_state: EvidenceSelectionState::Candidate,
                visibility: EvidenceVisibility::Restricted,
            },
        )
        .await
        .unwrap();
        assert_eq!(binding.run_id.as_deref(), Some("run"));

        assert!(
            publication_workspace(&store, "another-project", None, Some(&revision.id))
                .await
                .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_project_file_can_start_a_figure_of_its_own() {
        let (root, store) = fixture("new_item").await;
        let revision = draft_revision(&store).await;
        std::fs::write(root.join("plot.png"), b"png").unwrap();
        let input = |source_kind, source_id: &str| BindPublicationEvidenceInput {
            revision_id: revision.id.clone(),
            new_item: true,
            item_id: None,
            source_kind,
            source_id: source_id.into(),
            purpose: String::new(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Private,
        };
        let binding = bind_evidence(
            &store,
            "project",
            &input(WorkspaceSourceKind::File, "plot.png"),
        )
        .await
        .unwrap();
        let workspace = publication_workspace(&store, "project", None, Some(&revision.id))
            .await
            .unwrap();
        assert_eq!(workspace.items.len(), 1);
        assert_eq!(workspace.items[0].title, "Figure 1");
        assert_eq!(
            binding.item_id.as_deref(),
            Some(workspace.items[0].id.as_str())
        );

        // What the page reads is what the host sends.
        let sent = serde_json::to_value(&workspace).unwrap();
        let read: wisp_dto::PublicationWorkspaceInfo = serde_json::from_value(sent).unwrap();
        assert_eq!(read.evidence_files.len(), 1);
        assert_eq!(read.evidence_files[0].path, "plot.png");
        assert_eq!(read.evidence_files[0].state, "current");
        assert_eq!(read.lineage[0].path.as_deref(), Some("plot.png"));
        assert_eq!(read.lineage[0].producing_execution_id, None);

        // A conversation's message is no figure, and leaves none behind.
        assert!(bind_evidence(
            &store,
            "project",
            &input(WorkspaceSourceKind::ExecutionLog, "cell"),
        )
        .await
        .is_err());
        assert_eq!(
            store
                .list_publication_items(&revision.id)
                .await
                .unwrap()
                .len(),
            1
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn the_paper_keeps_one_conversation_until_a_new_one_is_wanted() {
        let (root, store) = fixture("conversation").await;
        store.create_project("other", "Other", "").await.unwrap();
        let first = paper_conversation_id(&store, "project", false)
            .await
            .unwrap();
        assert_eq!(
            paper_conversation_id(&store, "project", false)
                .await
                .unwrap(),
            first
        );
        assert_ne!(
            paper_conversation_id(&store, "other", false).await.unwrap(),
            first
        );
        let second = paper_conversation_id(&store, "project", true)
            .await
            .unwrap();
        assert_ne!(second, first);
        assert_eq!(
            paper_conversation_id(&store, "project", false)
                .await
                .unwrap(),
            second
        );

        // A deleted conversation is not brought back.
        store.delete_session(&second, "project").await.unwrap();
        let third = paper_conversation_id(&store, "project", false)
            .await
            .unwrap();
        assert_ne!(third, second);
        assert_eq!(
            store
                .live_frame_project_id(&third)
                .await
                .unwrap()
                .as_deref(),
            Some("project")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
