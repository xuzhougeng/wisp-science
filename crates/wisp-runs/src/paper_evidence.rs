//! `paper_evidence`: set a project file, a registered result or a Run as
//! evidence of a paper from the conversation, so nobody has to look the
//! source up by hand. The paper's figures, tables and source data are kept
//! in one place: the paper's draft version.

use std::path::Path;

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::{json, Value};
use wisp_llm::ToolSchema;
use wisp_store::{
    workspace_path_of, EvidenceBinding, EvidenceBindingDraft, EvidenceSelectionState,
    EvidenceSourceKind, EvidenceVisibility, Publication, PublicationItem, PublicationItemKind,
    PublicationRevision, PublicationRevisionState, StateScope, Store,
};
use wisp_tools::{Tool, ToolEnv, ToolResult};

use crate::paper_derivation::{self, Notes};
use crate::paper_results::{
    bound_path, evidence_files, move_item, offered_results, register_file, remove_item,
    rename_item, same_result, EvidenceFile, FileState,
};

/// Label of the version a paper started from the conversation begins with.
const FIRST_VERSION: &str = "Initial submission";
const TITLE_LIMIT: usize = 200;
const PURPOSE_LIMIT: usize = 4_000;
/// Figures and tables named one by one in what a turn is told about the page.
const PAGE_ITEMS: usize = 60;

pub struct PaperEvidenceTool {
    store: Store,
    scope: StateScope,
    frame_id: String,
}

impl PaperEvidenceTool {
    /// `frame_id` is the conversation a newly registered file is recorded
    /// under; `scope` is that conversation's state scope.
    pub fn new_in_scope(store: Store, scope: StateScope, frame_id: impl Into<String>) -> Self {
        Self {
            store,
            scope,
            frame_id: frame_id.into(),
        }
    }

    fn project(&self) -> &str {
        self.scope.project_id()
    }

    /// Papers are kept by the project itself, not by an exploration.
    fn require_mainline(&self) -> Result<()> {
        ensure!(
            matches!(self.scope, StateScope::Mainline { .. }),
            "Paper evidence is set from the project's own conversations. Keep the exploration's \
             results first, then set them as evidence."
        );
        Ok(())
    }

    /// Every paper of the project at its newest version, with what each
    /// item rests on.
    async fn list(&self, root: &Path) -> Result<Value> {
        let mut papers = Vec::new();
        for paper in self.store.list_publications(self.project()).await? {
            let Some(revision) = newest_revision(&self.store, &paper.id).await? else {
                papers.push(json!({ "id": paper.id, "title": paper.title, "items": [] }));
                continue;
            };
            let bindings = self.store.list_evidence_bindings(&revision.id).await?;
            let files = evidence_files(&self.store, root, &bindings).await?;
            let items: Vec<Value> = self
                .store
                .list_publication_items(&revision.id)
                .await?
                .iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "kind": item.kind.as_str(),
                        "title": item.title,
                        "derivation": paper_derivation::summary(item, &bindings),
                        "evidence": bindings
                            .iter()
                            .filter(|binding| binding.item_id.as_deref() == Some(&item.id))
                            .map(|binding| evidence_row(binding, &files))
                            .collect::<Vec<_>>(),
                    })
                })
                .collect();
            let unassigned: Vec<Value> = bindings
                .iter()
                .filter(|binding| binding.item_id.is_none())
                .map(|binding| evidence_row(binding, &files))
                .collect();
            papers.push(json!({
                "id": paper.id,
                "title": paper.title,
                "version": {
                    "id": revision.id,
                    "label": revision.label,
                    "state": revision.state.as_str(),
                    "editable": revision.state == PublicationRevisionState::Draft,
                },
                "items": items,
                "unassigned": unassigned,
            }));
        }
        Ok(json!({ "papers": papers }))
    }

    /// The paper named by id or title, without changing anything. With
    /// `wanted` unset the project's only paper is meant; a title no paper
    /// has is a paper to start.
    async fn find_paper(&self, wanted: Option<&str>) -> Result<PaperChoice> {
        let papers = self.store.list_publications(self.project()).await?;
        let Some(wanted) = wanted else {
            let mut papers = papers.into_iter();
            return match (papers.next(), papers.next()) {
                (Some(only), None) => Ok(PaperChoice::Existing(only)),
                (None, _) => bail!(
                    "This project has no paper yet. Pass `paper` with the paper's title to \
                     start one."
                ),
                (Some(first), Some(second)) => {
                    let titles: Vec<String> = [first, second]
                        .into_iter()
                        .chain(papers)
                        .map(|paper| format!("“{}”", paper.title))
                        .collect();
                    bail!(
                        "This project has several papers ({}). Pass `paper` with the title of \
                         the one meant.",
                        titles.join(", ")
                    )
                }
            };
        };
        if let Some(found) = papers.iter().find(|paper| paper.id == wanted) {
            return Ok(PaperChoice::Existing(found.clone()));
        }
        let same: Vec<&Publication> = papers
            .iter()
            .filter(|paper| same_title(&paper.title, wanted))
            .collect();
        match same.as_slice() {
            [found] => Ok(PaperChoice::Existing((*found).clone())),
            [] => Ok(PaperChoice::New(title(wanted)?)),
            _ => bail!("Several papers are titled “{wanted}”. Pass `paper` with the paper's id."),
        }
    }

    async fn start_paper(&self, title: &str) -> Result<Publication> {
        let id = uuid::Uuid::new_v4().to_string();
        self.store
            .create_publication(&id, self.project(), title, "")
            .await?;
        self.store
            .get_publication(&id)
            .await?
            .context("The new paper could not be read back")
    }

    /// The paper's draft: its newest version when that is a draft, or its
    /// first version when it has none.
    async fn draft_of(&self, paper: &Publication) -> Result<PublicationRevision> {
        match ensure_draft(&self.store, paper).await? {
            Some(draft) => Ok(draft),
            None => {
                self.store
                    .create_publication_revision(
                        &uuid::Uuid::new_v4().to_string(),
                        &paper.id,
                        None,
                        FIRST_VERSION,
                    )
                    .await
            }
        }
    }

    /// The figure, table or section named by id or title; a title the
    /// draft does not have adds it at the top level, as `kind`.
    async fn item_for(
        &self,
        revision: &str,
        wanted: &str,
        kind: Option<PublicationItemKind>,
    ) -> Result<(PublicationItem, bool)> {
        let items = self.store.list_publication_items(revision).await?;
        if let Some(found) = items.iter().find(|item| item.id == wanted) {
            return Ok((found.clone(), false));
        }
        let same: Vec<&PublicationItem> = items
            .iter()
            .filter(|item| same_title(&item.title, wanted))
            .collect();
        // Two items may share a title across kinds ("Results" section and table).
        let found = match kind {
            Some(kind) => same.iter().find(|item| item.kind == kind).or(same.first()),
            None => same.first(),
        };
        if let Some(found) = found {
            return Ok(((*found).clone(), false));
        }
        let item = PublicationItem {
            id: uuid::Uuid::new_v4().to_string(),
            revision_id: revision.to_owned(),
            parent_item_id: None,
            kind: kind.unwrap_or(PublicationItemKind::Figure),
            title: title(wanted)?,
            content: String::new(),
            // After every item, so it never takes a sibling's place.
            ordinal: items
                .iter()
                .map(|item| item.ordinal)
                .max()
                .map_or(0, |last| last + 1),
            metadata_json: "{}".into(),
            created_at: 0,
            updated_at: 0,
        };
        self.store.save_publication_item(&item).await?;
        Ok((item, true))
    }

    async fn set(&self, args: &Value, root: &Path) -> Result<Value> {
        self.require_mainline()?;
        let path = text_arg(args, "path");
        let artifact = text_arg(args, "artifact_id");
        let run = text_arg(args, "run_id");
        ensure!(
            [path, artifact, run].iter().flatten().count() == 1,
            "Pass exactly one of `path`, `artifact_id` or `run_id` as the evidence"
        );
        let wanted_item = text_arg(args, "item")
            .context("Pass `item`: the figure, table or section it is for")?;
        let kind = match text_arg(args, "item_kind") {
            Some(kind) => Some(item_kind(kind)?),
            None => None,
        };
        let purpose = text_arg(args, "purpose").unwrap_or_default();
        ensure!(
            purpose.chars().count() <= PURPOSE_LIMIT,
            "`purpose` is at most {PURPOSE_LIMIT} characters"
        );
        // Everything is checked before anything is written, so a refused
        // call leaves no empty paper and no stray result behind.
        let choice = self.find_paper(text_arg(args, "paper")).await?;
        if let PaperChoice::Existing(paper) = &choice {
            ensure_draft(&self.store, paper).await?;
        }
        let source = match (path, artifact, run) {
            (Some(path), _, _) => {
                let file =
                    register_file(&self.store, &self.scope, Some(&self.frame_id), root, path)
                        .await?;
                Source {
                    kind: EvidenceSourceKind::ArtifactVersion,
                    id: file.version_id,
                    artifact: Some(file.artifact_id),
                    name: file.name,
                    path: Some(file.path),
                    registered: file.registered,
                }
            }
            (_, Some(artifact), _) => {
                let found = self
                    .store
                    .get_latest_artifact_version_context(artifact)
                    .await?
                    .filter(|found| found.project_id == self.project())
                    .context("That result is not in this project")?;
                Source {
                    kind: EvidenceSourceKind::ArtifactVersion,
                    id: found.version.id,
                    artifact: Some(found.version.artifact_id),
                    name: found.filename,
                    path: found
                        .logical_key
                        .as_deref()
                        .and_then(workspace_path_of)
                        .map(str::to_owned),
                    registered: false,
                }
            }
            (_, _, Some(run)) => {
                let found = self
                    .store
                    .get_run(run)
                    .await?
                    .filter(|found| found.project_id == self.project())
                    .context("That run is not in this project")?;
                Source {
                    kind: EvidenceSourceKind::Run,
                    id: found.id,
                    artifact: None,
                    name: found.title,
                    path: None,
                    registered: false,
                }
            }
            _ => unreachable!("exactly one source was checked above"),
        };
        let (paper, paper_created) = match choice {
            PaperChoice::Existing(paper) => (paper, false),
            PaperChoice::New(title) => (self.start_paper(&title).await?, true),
        };
        let revision = self.draft_of(&paper).await?;
        let (item, item_created) = self.item_for(&revision.id, wanted_item, kind).await?;

        let bound: Vec<EvidenceBinding> = self
            .store
            .list_evidence_bindings(&revision.id)
            .await?
            .into_iter()
            .filter(|binding| binding.item_id.as_deref() == Some(&item.id))
            .collect();
        let same = bound
            .iter()
            .find(|binding| binding.source_kind == source.kind && binding.source_id == source.id);
        // The same file bound at an older content: this call supersedes it.
        let older: Vec<&EvidenceBinding> = bound
            .iter()
            .filter(|binding| {
                binding.source_id != source.id
                    && same_result(binding, source.artifact.as_deref(), source.path.as_deref())
            })
            .collect();
        // A reason given earlier stays when this call gives none.
        let purpose = if purpose.is_empty() {
            same.or(older.first().copied())
                .map(|binding| binding.purpose.clone())
                .unwrap_or_default()
        } else {
            purpose.to_owned()
        };
        let binding = self
            .store
            .save_evidence_binding(&EvidenceBindingDraft {
                id: same
                    .map(|binding| binding.id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                revision_id: revision.id.clone(),
                item_id: Some(item.id.clone()),
                source_kind: source.kind,
                source_id: source.id.clone(),
                purpose,
                supported_claim_item_id: same
                    .and_then(|binding| binding.supported_claim_item_id.clone()),
                selection_state: same.map_or(EvidenceSelectionState::Selected, |binding| {
                    binding.selection_state
                }),
                visibility: same.map_or(EvidenceVisibility::Private, |binding| binding.visibility),
            })
            .await?;
        for binding in &older {
            self.store.delete_evidence_binding(&binding.id).await?;
        }
        Ok(json!({
            "paper": { "id": paper.id, "title": paper.title, "created": paper_created },
            "version": { "id": revision.id, "label": revision.label },
            "item": {
                "id": item.id,
                "kind": item.kind.as_str(),
                "title": item.title,
                "created": item_created,
            },
            "evidence": {
                "binding_id": binding.id,
                "kind": source.kind.as_str(),
                "name": source.name,
                "path": source.path,
                "purpose": binding.purpose,
                "already_set": same.is_some(),
                "registered_new_version": source.registered,
                "replaced_older_versions": older.len(),
            },
        }))
    }

    /// The project's figures and tables the paper does not use yet, so a
    /// paper can be put together without the user naming every file.
    async fn candidates(&self, args: &Value, root: &Path) -> Result<Value> {
        self.require_mainline()?;
        let has_papers = !self
            .store
            .list_publications(self.project())
            .await?
            .is_empty();
        let revision = match text_arg(args, "paper") {
            None if !has_papers => None,
            wanted => match self.find_paper(wanted).await? {
                PaperChoice::Existing(paper) => newest_revision(&self.store, &paper.id).await?,
                PaperChoice::New(_) => None,
            },
        };
        let offered = offered_results(
            &self.store,
            self.project(),
            root,
            revision.as_ref().map(|revision| revision.id.as_str()),
        )
        .await?;
        let results: Vec<Value> = offered
            .results
            .iter()
            .map(|result| {
                json!({
                    "name": result.name,
                    "kind": result.kind.as_str(),
                    "paths": result.paths,
                    "artifact_id": result.artifact_id,
                    "made_at": chrono::DateTime::from_timestamp(result.made_at, 0)
                        .map(|at| at.to_rfc3339()),
                    "conversation": result.session_title,
                    "run": result.run_title,
                })
            })
            .collect();
        Ok(json!({ "results": results, "older_results_left_out": offered.more }))
    }

    /// The figure or table of the paper's draft that `item` names, with its
    /// revision. Unlike `set`, nothing is added for an unknown title.
    async fn existing_item(&self, args: &Value) -> Result<(String, PublicationItem)> {
        self.require_mainline()?;
        let wanted =
            text_arg(args, "item").context("Pass `item`: the figure or table to change")?;
        let PaperChoice::Existing(paper) = self.find_paper(text_arg(args, "paper")).await? else {
            bail!("This project has no paper with that title");
        };
        let revision = ensure_draft(&self.store, &paper)
            .await?
            .context("The paper has no figures or tables yet")?;
        let items = self.store.list_publication_items(&revision.id).await?;
        let found = match items.iter().find(|item| item.id == wanted) {
            Some(found) => found.clone(),
            None => {
                let same: Vec<&PublicationItem> = items
                    .iter()
                    .filter(|item| same_title(&item.title, wanted))
                    .collect();
                match same.as_slice() {
                    [found] => (*found).clone(),
                    [] => bail!("The paper has no “{wanted}”. Call `list` to see what it has."),
                    _ => bail!("Several items are titled “{wanted}”. Pass `item` with its id."),
                }
            }
        };
        Ok((revision.id, found))
    }

    /// Checks how a figure or table was derived against the project's
    /// records and keeps the result with it.
    async fn derive(&self, args: &Value, root: &Path) -> Result<Value> {
        let notes = Notes::from_args(args)?;
        let (_, item) = self.existing_item(args).await?;
        ensure!(
            paper_derivation::is_derivable(item.kind),
            "Only a figure, a table or a supplementary item has a derivation"
        );
        let outcome =
            paper_derivation::derive(&self.store, self.project(), root, &item, notes).await?;
        let mut report = outcome.report();
        let scripts = paper_derivation::project_scripts(root).await;
        let hints = paper_derivation::hints(&scripts, &outcome.derivation);
        if !hints.is_empty() {
            report["hints_from_scripts"] = json!({
                "what": "What the project's scripts, as their source reads now, suggest about a gap. \
                         Not a record: nobody knows that the script ran, or ran as it reads now, \
                         and it changes no level. Read the script before you state anything from \
                         it. A file that a script writes is not starting data: do not declare it \
                         in `origins`; have the step that makes it on record instead.",
                "hints": hints,
            });
        }
        report["item"] = json!({
            "id": item.id,
            "kind": item.kind.as_str(),
            "title": item.title,
        });
        Ok(report)
    }

    async fn rename(&self, args: &Value) -> Result<Value> {
        let wanted = title(text_arg(args, "title").context("Pass `title`: the new title")?)?;
        let (revision, item) = self.existing_item(args).await?;
        rename_item(&self.store, &item.id, &revision, &wanted).await?;
        self.order(&revision).await
    }

    async fn reorder(&self, args: &Value) -> Result<Value> {
        let up = match text_arg(args, "direction") {
            Some("up") => true,
            Some("down") => false,
            _ => bail!("Pass `direction`: up or down"),
        };
        let (revision, item) = self.existing_item(args).await?;
        move_item(&self.store, &item.id, &revision, up).await?;
        self.order(&revision).await
    }

    /// The titles after a change: moving or removing one renumbers others.
    async fn order(&self, revision: &str) -> Result<Value> {
        let items: Vec<Value> = self
            .store
            .list_publication_items(revision)
            .await?
            .iter()
            .map(|item| json!({ "id": item.id, "kind": item.kind.as_str(), "title": item.title }))
            .collect();
        Ok(json!({ "items": items }))
    }

    async fn remove(&self, args: &Value) -> Result<Value> {
        self.require_mainline()?;
        if text_arg(args, "binding_id").is_none() && text_arg(args, "item").is_some() {
            let (revision, item) = self.existing_item(args).await?;
            remove_item(&self.store, &item.id, &revision).await?;
            return self.order(&revision).await;
        }
        let id = text_arg(args, "binding_id")
            .context("Pass `binding_id` (from `list`) of one file, or `item` for a whole figure")?;
        let binding = self
            .store
            .get_evidence_binding(id)
            .await?
            .context("That evidence is not set")?;
        let revision = self
            .store
            .get_publication_revision(&binding.revision_id)
            .await?
            .context("That evidence is not set")?;
        self.store
            .get_publication(&revision.publication_id)
            .await?
            .filter(|paper| paper.project_id == self.project())
            .context("That evidence is not in this project")?;
        ensure!(
            revision.state == PublicationRevisionState::Draft,
            "Evidence of a finalized version cannot be removed"
        );
        self.store.delete_evidence_binding(id).await?;
        Ok(json!({ "removed": id }))
    }
}

/// What a turn is told when the paper's figures and tables are on screen
/// beside the conversation, so "this figure" and "pick the best ones" need no
/// explanation. `revision` is the version shown; `None` before there is one.
pub async fn page_context(
    store: &Store,
    project: &str,
    root: &Path,
    revision: Option<&str>,
) -> Result<String> {
    let shown = match revision {
        Some(id) => match store.get_publication_revision(id).await? {
            Some(revision) => store
                .get_publication(&revision.publication_id)
                .await?
                .filter(|paper| paper.project_id == project)
                .map(|paper| (paper, revision)),
            None => None,
        },
        None => None,
    };
    let mut lines = vec![
        "The user is on the project's publication page, where the paper's figures and tables are \
         put together, and is talking to you beside it. “This figure”, “the pictures here” and \
         similar mean what that page shows."
            .to_owned(),
    ];
    let mut editable = true;
    if let Some((paper, revision)) = shown {
        editable = revision.state == PublicationRevisionState::Draft;
        lines.push(format!(
            "Paper: “{}” (id {}), version “{}”{}.",
            paper.title,
            paper.id,
            revision.label,
            if editable { "" } else { ", finalized" }
        ));
        let bindings = store.list_evidence_bindings(&revision.id).await?;
        let files = evidence_files(store, root, &bindings).await?;
        let items: Vec<PublicationItem> = store
            .list_publication_items(&revision.id)
            .await?
            .into_iter()
            .filter(|item| {
                matches!(
                    item.kind,
                    PublicationItemKind::Figure
                        | PublicationItemKind::Table
                        | PublicationItemKind::Supplement
                )
            })
            .collect();
        if items.is_empty() {
            lines.push("It has no figures or tables yet.".into());
        } else {
            lines.push("Its figures and tables, in order:".into());
        }
        for item in items.iter().take(PAGE_ITEMS) {
            let sources: Vec<String> = bindings
                .iter()
                .filter(|binding| {
                    binding.item_id.as_deref() == Some(&item.id)
                        && binding.selection_state == EvidenceSelectionState::Selected
                })
                .map(|binding| {
                    let name = bound_path(binding)
                        .or_else(|| snapshot_text(binding, "filename"))
                        .or_else(|| snapshot_text(binding, "title"))
                        .unwrap_or_else(|| binding.source_kind.as_str().to_owned());
                    let Some(file) = files.iter().find(|file| file.binding_id == binding.id) else {
                        return name;
                    };
                    let mut notes = Vec::new();
                    if file.state != FileState::Current {
                        notes.push(format!("{} since", file.state.as_str()));
                    }
                    if !file.changed_inputs.is_empty() {
                        notes.push(format!(
                            "may be out of date, its input changed since: {}",
                            file.changed_inputs.join(", ")
                        ));
                    }
                    if notes.is_empty() {
                        name
                    } else {
                        format!("{name} ({})", notes.join("; "))
                    }
                })
                .collect();
            lines.push(format!(
                "- {} [{}]: {}{}",
                item.title,
                item.kind.as_str(),
                if sources.is_empty() {
                    "no file yet".to_owned()
                } else {
                    sources.join(", ")
                },
                match paper_derivation::summary(item, &bindings) {
                    Some(derivation) => format!("; derivation {derivation}"),
                    None if sources.is_empty() => String::new(),
                    None => "; derivation not checked".to_owned(),
                }
            ));
        }
        if items.len() > PAGE_ITEMS {
            lines.push(format!("- and {} more", items.len() - PAGE_ITEMS));
        }
    } else {
        lines.push("The project has no paper yet.".into());
    }
    lines.push(
        "The page also offers the project's results that the paper does not use yet; \
         `paper_evidence` with action `candidates` returns them."
            .into(),
    );
    lines.push(
        "When asked to judge, compare or choose, look first: open each image with `view_image` \
         and read each table with `read`. When a figure has several formats, look at its PNG or \
         JPEG; one kept only as PDF, SVG or TIFF has to be rendered to PNG in a hidden folder \
         such as `.cache/` before you can see it. Never judge a picture by its file name, and \
         say which ones you could not see. Base what you say on what is visible: what it shows, \
         whether labels, units, legends and sizes can be read, and what repeats another figure."
            .into(),
    );
    lines.push(
        "When asked how a figure or table came about, what it rests on or what is missing, call \
         `paper_evidence` with action `derive` for it. The level and the gaps it returns are \
         computed from the project's records; report them as they are and never state a level \
         of your own."
            .into(),
    );
    lines.push(if editable {
        "Recommend with a short reason each, and name files as the page does. Change the paper \
         with `paper_evidence` only for what the user asked for or agreed to; the page updates \
         by itself. Take something out of the paper only when the user says so. Files of the \
         project are never to be deleted for this."
            .into()
    } else {
        "This version is finalized and cannot be changed; a new version has to be started on the \
         page first."
            .into()
    });
    Ok(lines.join("\n"))
}

enum PaperChoice {
    Existing(Publication),
    /// The title of a paper to start.
    New(String),
}

/// The paper's newest version when it is a draft, `None` when the paper
/// has no version yet; a finalized newest version is refused.
async fn ensure_draft(store: &Store, paper: &Publication) -> Result<Option<PublicationRevision>> {
    match newest_revision(store, &paper.id).await? {
        None => Ok(None),
        Some(revision) if revision.state == PublicationRevisionState::Draft => Ok(Some(revision)),
        Some(revision) => bail!(
            "The newest version of “{}” ({}) is finalized and cannot be changed. Start a new \
             version on the paper's page first.",
            paper.title,
            revision.label
        ),
    }
}

struct Source {
    kind: EvidenceSourceKind,
    /// The exact artifact version, or the run.
    id: String,
    artifact: Option<String>,
    name: String,
    path: Option<String>,
    registered: bool,
}

async fn newest_revision(store: &Store, paper: &str) -> Result<Option<PublicationRevision>> {
    Ok(store
        .list_publication_revisions(paper)
        .await?
        .into_iter()
        .max_by_key(|revision| revision.revision_number))
}

fn same_title(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn title(text: &str) -> Result<String> {
    let text = text.trim();
    ensure!(!text.is_empty(), "A title is needed");
    ensure!(
        text.chars().count() <= TITLE_LIMIT,
        "A title is at most {TITLE_LIMIT} characters"
    );
    Ok(text.to_owned())
}

fn item_kind(kind: &str) -> Result<PublicationItemKind> {
    Ok(match kind {
        "section" => PublicationItemKind::Section,
        "claim" => PublicationItemKind::Claim,
        "figure" => PublicationItemKind::Figure,
        "table" => PublicationItemKind::Table,
        "methods" => PublicationItemKind::Methods,
        "supplement" => PublicationItemKind::Supplement,
        other => bail!(
            "Unknown item_kind “{other}”; use figure, table, supplement, section, claim or methods"
        ),
    })
}

/// A non-empty string argument, trimmed.
fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// A text field of what the binding kept of its source when it was set.
fn snapshot_text(binding: &EvidenceBinding, key: &str) -> Option<String> {
    serde_json::from_str::<Value>(&binding.source_snapshot_json)
        .ok()?
        .get(key)?
        .as_str()
        .map(str::to_owned)
}

/// `state` compares the paper's copy with the project's file: `current`,
/// `changed` when the file was made again since, or `missing`.
/// `changed_inputs` are the files it was made from that changed since.
fn evidence_row(binding: &EvidenceBinding, files: &[EvidenceFile]) -> Value {
    let file = files.iter().find(|file| file.binding_id == binding.id);
    json!({
        "binding_id": binding.id,
        "kind": binding.source_kind.as_str(),
        "name": snapshot_text(binding, "filename").or_else(|| snapshot_text(binding, "title")),
        "path": bound_path(binding),
        "state": file.map(|file| file.state.as_str()),
        "changed_inputs": file.map(|file| file.changed_inputs.as_slice()).unwrap_or_default(),
        "purpose": binding.purpose,
        "selection": binding.selection_state.as_str(),
    })
}

#[async_trait::async_trait]
impl Tool for PaperEvidenceTool {
    fn name(&self) -> &str {
        "paper_evidence"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "paper_evidence",
            "Manage what the project's paper rests on: its figures, tables and their source \
             data. Use `set` when the user asks to set, mark or keep a file, figure, table, \
             source data or run as evidence or material of their paper: it registers the \
             project file at `path` at the content it has now (or takes an already registered \
             result by `artifact_id`, or a run by `run_id`) and binds it to `item`, the figure, \
             table or section of the paper it is for, adding the paper or the item when the \
             title is new. Setting the same file again after it changed replaces the older \
             content. `list` shows every paper with its items and evidence; evidence with \
             `changed_inputs` was made from files that changed since and may have to be made \
             again, so say so before relying on it; `candidates` shows \
             the figures and tables the project's conversations and runs made that the paper \
             does not use yet, newest first: use it when the user asks to put the paper's \
             figures together, propose which result is which figure, and `set` the ones the \
             user agrees to, one `set` per path when a figure has several formats. `remove` unbinds \
             one by `binding_id`. Call `list` first when unsure which paper or item is meant; \
             never ask the user to look a file up on the paper's page. `rename` gives the figure \
             or table `item` a new `title`; `move` takes it one place `up` or `down` among its \
             kind and renumbers; `remove` with `item` instead of `binding_id` takes the whole \
             figure or table out of the paper, which never deletes a project file. `derive` \
             checks how the figure or table `item` came about: it follows the project's records \
             back from the paper's file (the code that wrote it, the files that code read, the \
             code that wrote those) and returns the steps, a level and every gap. The level is \
             computed from the records, never by you. Call it first with `item` alone, then \
             read the code and scripts involved and call it again with what you found: `steps` \
             says what each step does and, where the record does not list them, which files \
             it reads, or that it reads no data; `origins` declares the data that entered the project from outside \
             and where it came from; `open` lists what you could not confirm, such as a \
             threshold, a sample size or a test named in the figure but absent from the code. \
             A part you leave out stays as you stated it before. Tell the user the level and \
             the gaps as returned.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "candidates", "set", "rename", "move", "remove", "derive"] },
                    "path": {
                        "type": "string",
                        "description": "A file in the project folder, relative to it or absolute."
                    },
                    "artifact_id": {
                        "type": "string",
                        "description": "A registered result, instead of `path`."
                    },
                    "run_id": {
                        "type": "string",
                        "description": "A run, instead of `path`."
                    },
                    "paper": {
                        "type": "string",
                        "description": "The paper's title or id. Optional when the project has one paper; a new title starts that paper."
                    },
                    "item": {
                        "type": "string",
                        "description": "Title or id of the figure, table or section the evidence is for, e.g. \"Figure 1\". `set` adds it when the draft does not have it."
                    },
                    "item_kind": {
                        "type": "string",
                        "enum": ["figure", "table", "supplement", "section", "claim", "methods"],
                        "description": "Kind of a newly added item; figure when omitted."
                    },
                    "purpose": {
                        "type": "string",
                        "description": "What the evidence is there, and why it was chosen, e.g. \"Panel B image\" or \"Source data of panel B\"."
                    },
                    "binding_id": {
                        "type": "string",
                        "description": "For `remove`: the evidence's binding_id from `list`."
                    },
                    "title": {
                        "type": "string",
                        "description": "For `rename`: the new title, with its number, e.g. \"Figure 2. Survival by group\"."
                    },
                    "direction": {
                        "type": "string",
                        "enum": ["up", "down"],
                        "description": "For `move`."
                    },
                    "steps": {
                        "type": "array",
                        "description": "For `derive`: what you found each step to do, one entry per file a step made. Of a file that was read and rewritten in place, `does` and `reads` are about the last step that wrote it.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file": { "type": "string", "description": "The project file the step made." },
                                "does": { "type": "string", "description": "What the step does, in one or two sentences: method, filters, parameters." },
                                "reads": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Files the step reads that its record does not list, e.g. the inputs of a script it ran, or a file outside the project. Each is checked against the code."
                                },
                                "no_inputs": {
                                    "type": "string",
                                    "description": "Only for a step that reads no data from anywhere: where the content comes from, e.g. a diagram drawn by the code, values simulated with a seed, a data set that ships with a package. Shown to the user as your declaration. Never for code that uses a variable an earlier call loaded, or that read the file it rewrote: make that result again in one call that reads the data from its file. Of a file that several steps rewrote, it is said of the one that reads no data. State it again once the file was made again."
                                }
                            },
                            "required": ["file"]
                        }
                    },
                    "origins": {
                        "type": "array",
                        "description": "For `derive`: the starting data, replacing what was declared before. Only files that entered the project from outside (measured, downloaded, given by the user), never a file the project's code made.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string" },
                                "what": { "type": "string", "description": "Where it came from: instrument, accession, URL, who provided it." },
                                "repin": { "type": "boolean", "description": "Take the content the file has now, after the user confirmed a changed file is the one meant." }
                            },
                            "required": ["path", "what"]
                        }
                    },
                    "open": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "For `derive`: what you could not confirm from the code, one sentence each. Shown to the user as yours, apart from the gaps found on record."
                    }
                },
                "required": ["action"]
            }),
        )
    }

    fn preview(&self, args: &Value) -> String {
        let action = text_arg(args, "action").unwrap_or_default();
        let source = ["path", "artifact_id", "run_id", "binding_id"]
            .into_iter()
            .find_map(|key| text_arg(args, key));
        match (source, text_arg(args, "item")) {
            (Some(source), Some(item)) => format!("{action} {source} → {item}"),
            (Some(source), None) => format!("{action} {source}"),
            (None, Some(item)) => match text_arg(args, "title").or(text_arg(args, "direction")) {
                Some(change) => format!("{action} {item} → {change}"),
                None => format!("{action} {item}"),
            },
            _ => action.to_owned(),
        }
    }

    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        let result = match text_arg(args, "action") {
            Some("list") => self.list(env.project_root()).await,
            Some("candidates") => self.candidates(args, env.project_root()).await,
            Some("set") => self.set(args, env.project_root()).await,
            Some("rename") => self.rename(args).await,
            Some("move") => self.reorder(args).await,
            Some("remove") => self.remove(args).await,
            Some("derive") => self.derive(args, env.project_root()).await,
            _ => Err(anyhow!(
                "paper_evidence requires action: list, candidates, set, rename, move, remove or \
                 derive"
            )),
        };
        match result {
            Ok(value) => ToolResult::ok(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            ),
            Err(error) => ToolResult::fail(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use wisp_tools::ToolEvent;

    struct TestEnv(PathBuf);

    #[async_trait::async_trait]
    impl ToolEnv for TestEnv {
        fn project_root(&self) -> &Path {
            &self.0
        }
        async fn confirm(&self, _message: &str) -> bool {
            true
        }
        async fn emit(&self, _event: ToolEvent) {}
    }

    struct Fixture {
        store: Store,
        root: PathBuf,
        tool: PaperEvidenceTool,
        env: TestEnv,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }

    async fn fixture() -> Fixture {
        let root =
            std::env::temp_dir().join(format!("wisp_paper_evidence_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("figures")).unwrap();
        let store = Store::open(Path::new(":memory:")).await.unwrap();
        store
            .create_project("p1", "p1", &root.to_string_lossy())
            .await
            .unwrap();
        store
            .create_frame("f1", "p1", "main", "model")
            .await
            .unwrap();
        let tool = PaperEvidenceTool::new_in_scope(store.clone(), StateScope::mainline("p1"), "f1");
        Fixture {
            store,
            env: TestEnv(root.clone()),
            root,
            tool,
        }
    }

    async fn call(fixture: &Fixture, args: Value) -> (bool, Value) {
        let result = fixture.tool.run(&args, &fixture.env).await;
        let value = serde_json::from_str(&result.content)
            .unwrap_or_else(|_| Value::String(result.content.clone()));
        (result.success, value)
    }

    async fn only_draft(fixture: &Fixture) -> PublicationRevision {
        let papers = fixture.store.list_publications("p1").await.unwrap();
        assert_eq!(papers.len(), 1);
        let revisions = fixture
            .store
            .list_publication_revisions(&papers[0].id)
            .await
            .unwrap();
        assert_eq!(revisions.len(), 1);
        revisions.into_iter().next().unwrap()
    }

    #[tokio::test]
    async fn a_file_path_becomes_evidence_of_a_new_paper_and_figure() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png-bytes").unwrap();

        let (ok, set) = call(
            &fixture,
            json!({
                "action": "set",
                "path": "figures/fig1.png",
                "paper": "Estrogen paper",
                "item": "Figure 1",
                "purpose": "Panel A image",
            }),
        )
        .await;

        assert!(ok, "{set}");
        assert_eq!(set["paper"]["created"], true);
        assert_eq!(set["item"]["created"], true);
        assert_eq!(set["item"]["kind"], "figure");
        assert_eq!(set["evidence"]["path"], "figures/fig1.png");
        assert_eq!(set["evidence"]["registered_new_version"], true);
        let revision = only_draft(&fixture).await;
        let bindings = fixture
            .store
            .list_evidence_bindings(&revision.id)
            .await
            .unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].source_kind, EvidenceSourceKind::ArtifactVersion);
        assert_eq!(bindings[0].purpose, "Panel A image");
        assert_eq!(
            bindings[0].selection_state,
            EvidenceSelectionState::Selected
        );

        let (ok, listed) = call(&fixture, json!({ "action": "list" })).await;
        assert!(ok);
        let evidence = &listed["papers"][0]["items"][0]["evidence"][0];
        assert_eq!(evidence["name"], "fig1.png");
        assert_eq!(evidence["path"], "figures/fig1.png");
    }

    #[tokio::test]
    async fn setting_an_unchanged_file_again_keeps_one_binding_and_its_reason() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png-bytes").unwrap();
        let args = json!({
            "action": "set",
            "path": "figures/fig1.png",
            "paper": "Paper",
            "item": "Figure 1",
            "purpose": "Panel A image",
        });
        let (_, first) = call(&fixture, args.clone()).await;

        // The only paper is meant, the item is found whatever its case, and
        // the reason given before stays.
        let (ok, second) = call(
            &fixture,
            json!({ "action": "set", "path": "figures/fig1.png", "item": "figure 1" }),
        )
        .await;

        assert!(ok, "{second}");
        assert_eq!(second["evidence"]["already_set"], true);
        assert_eq!(second["evidence"]["registered_new_version"], false);
        assert_eq!(
            second["evidence"]["binding_id"],
            first["evidence"]["binding_id"]
        );
        assert_eq!(second["evidence"]["purpose"], "Panel A image");
        assert_eq!(second["item"]["created"], false);
        let revision = only_draft(&fixture).await;
        assert_eq!(
            fixture
                .store
                .list_publication_items(&revision.id)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn a_changed_file_replaces_its_older_content_on_the_same_item() {
        let fixture = fixture().await;
        let file = fixture.root.join("figures/fig1.png");
        std::fs::write(&file, b"first").unwrap();
        let args = json!({
            "action": "set",
            "path": "figures/fig1.png",
            "paper": "Paper",
            "item": "Figure 1",
            "purpose": "Panel A image",
        });
        let (_, first) = call(&fixture, args.clone()).await;
        std::fs::write(&file, b"second, regenerated").unwrap();

        let (ok, second) = call(
            &fixture,
            json!({ "action": "set", "path": "figures/fig1.png", "item": "Figure 1" }),
        )
        .await;

        assert!(ok, "{second}");
        assert_eq!(second["evidence"]["registered_new_version"], true);
        assert_eq!(second["evidence"]["replaced_older_versions"], 1);
        assert_eq!(second["evidence"]["purpose"], "Panel A image");
        assert_ne!(
            second["evidence"]["binding_id"],
            first["evidence"]["binding_id"]
        );
        let revision = only_draft(&fixture).await;
        let bindings = fixture
            .store
            .list_evidence_bindings(&revision.id)
            .await
            .unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(
            snapshot_text(&bindings[0], "filename").as_deref(),
            Some("fig1.png")
        );
    }

    #[tokio::test]
    async fn source_data_joins_the_figure_it_belongs_to() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png").unwrap();
        std::fs::write(fixture.root.join("figures/fig1_source.csv"), b"a,b\n1,2\n").unwrap();
        call(
            &fixture,
            json!({ "action": "set", "path": "figures/fig1.png", "paper": "Paper", "item": "Figure 1" }),
        )
        .await;

        let (ok, set) = call(
            &fixture,
            json!({
                "action": "set",
                "path": "figures/fig1_source.csv",
                "item": "Figure 1",
                "purpose": "Source data of panel A",
            }),
        )
        .await;

        assert!(ok, "{set}");
        let (_, listed) = call(&fixture, json!({ "action": "list" })).await;
        let evidence = listed["papers"][0]["items"][0]["evidence"]
            .as_array()
            .unwrap();
        assert_eq!(evidence.len(), 2);
        assert!(evidence
            .iter()
            .any(|row| row["path"] == "figures/fig1_source.csv"
                && row["purpose"] == "Source data of panel A"));
    }

    #[tokio::test]
    async fn a_refused_file_leaves_no_paper_behind() {
        let fixture = fixture().await;
        let outside = std::env::temp_dir().join(format!("wisp_outside_{}", uuid::Uuid::new_v4()));
        std::fs::write(&outside, b"elsewhere").unwrap();

        let (missing, _) = call(
            &fixture,
            json!({ "action": "set", "path": "figures/none.png", "paper": "Paper", "item": "Figure 1" }),
        )
        .await;
        let (elsewhere, refused) = call(
            &fixture,
            json!({
                "action": "set",
                "path": outside.to_string_lossy(),
                "paper": "Paper",
                "item": "Figure 1",
            }),
        )
        .await;
        std::fs::remove_file(&outside).ok();

        assert!(!missing);
        assert!(!elsewhere);
        assert!(refused
            .as_str()
            .unwrap()
            .contains("outside the project folder"));
        assert!(fixture
            .store
            .list_publications("p1")
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn the_paper_must_be_named_when_there_is_none_or_several() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png").unwrap();
        let unnamed = json!({ "action": "set", "path": "figures/fig1.png", "item": "Figure 1" });

        let (none, _) = call(&fixture, unnamed.clone()).await;
        for name in ["First", "Second"] {
            let (ok, _) = call(
                &fixture,
                json!({ "action": "set", "path": "figures/fig1.png", "paper": name, "item": "Figure 1" }),
            )
            .await;
            assert!(ok);
        }
        let (several, refused) = call(&fixture, unnamed).await;

        assert!(!none);
        assert!(!several);
        assert!(refused.as_str().unwrap().contains("“First”"));
        assert_eq!(
            fixture.store.list_publications("p1").await.unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn evidence_is_removed_by_its_binding_and_only_in_this_project() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png").unwrap();
        let (_, set) = call(
            &fixture,
            json!({ "action": "set", "path": "figures/fig1.png", "paper": "Paper", "item": "Figure 1" }),
        )
        .await;
        let binding = set["evidence"]["binding_id"].as_str().unwrap().to_owned();
        fixture
            .store
            .create_project("p2", "p2", &fixture.root.to_string_lossy())
            .await
            .unwrap();
        let other = PaperEvidenceTool::new_in_scope(
            fixture.store.clone(),
            StateScope::mainline("p2"),
            "f1",
        );

        let foreign = other
            .run(
                &json!({ "action": "remove", "binding_id": binding }),
                &fixture.env,
            )
            .await;
        let (removed, _) = call(
            &fixture,
            json!({ "action": "remove", "binding_id": binding }),
        )
        .await;

        assert!(!foreign.success);
        assert!(removed);
        let revision = only_draft(&fixture).await;
        assert!(fixture
            .store
            .list_evidence_bindings(&revision.id)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn an_exploration_cannot_set_paper_evidence() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png").unwrap();
        let tool = PaperEvidenceTool::new_in_scope(
            fixture.store.clone(),
            StateScope::exploration("p1", "e1"),
            "f1",
        );

        let result = tool
            .run(
                &json!({ "action": "set", "path": "figures/fig1.png", "paper": "Paper", "item": "Figure 1" }),
                &fixture.env,
            )
            .await;

        assert!(!result.success);
        assert!(fixture
            .store
            .list_publications("p1")
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn candidates_are_the_results_no_item_uses_yet() {
        let fixture = fixture().await;
        for name in ["figures/one.png", "figures/two.png"] {
            std::fs::write(fixture.root.join(name), name.as_bytes()).unwrap();
        }
        fixture
            .store
            .insert_execution_log(&wisp_store::ExecLog {
                id: "cell".into(),
                frame_id: "f1".into(),
                cell_index: 1,
                tool: "python".into(),
                language: "python".into(),
                source: "plot()".into(),
                stdout: String::new(),
                stderr: String::new(),
                exit_status: "ok".into(),
                wall_s: None,
                files_written: vec!["figures/one.png".into(), "figures/two.png".into()],
                files_read: Vec::new(),
                env_hash: None,
            })
            .await
            .unwrap();
        // Useful before there is any paper.
        let (ok, all) = call(&fixture, json!({ "action": "candidates" })).await;
        assert!(ok, "{all}");
        assert_eq!(all["results"].as_array().unwrap().len(), 2);

        call(
            &fixture,
            json!({ "action": "set", "path": "figures/one.png", "paper": "Paper", "item": "Figure 1" }),
        )
        .await;
        let (ok, left) = call(&fixture, json!({ "action": "candidates" })).await;
        assert!(ok, "{left}");
        let left = left["results"].as_array().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0]["paths"], json!(["figures/two.png"]));
    }

    #[tokio::test]
    async fn figures_are_renamed_moved_and_taken_out_by_title() {
        let fixture = fixture().await;
        for (name, item) in [("one", "Figure 1"), ("two", "Figure 2")] {
            let path = format!("figures/{name}.png");
            std::fs::write(fixture.root.join(&path), name.as_bytes()).unwrap();
            let (ok, set) = call(
                &fixture,
                json!({ "action": "set", "path": path, "paper": "Paper", "item": item }),
            )
            .await;
            assert!(ok, "{set}");
        }
        let titles = |value: &Value| -> Vec<String> {
            value["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["title"].as_str().unwrap().to_owned())
                .collect()
        };
        let (ok, renamed) = call(
            &fixture,
            json!({ "action": "rename", "item": "figure 2", "title": "Figure 2. Survival" }),
        )
        .await;
        assert!(ok, "{renamed}");
        let (ok, moved) = call(
            &fixture,
            json!({ "action": "move", "item": "Figure 2. Survival", "direction": "up" }),
        )
        .await;
        assert!(ok, "{moved}");
        assert_eq!(titles(&moved), ["Figure 1. Survival", "Figure 2"]);

        // The project's file was made again since.
        std::fs::write(fixture.root.join("figures/two.png"), b"TWO").unwrap();
        let (_, listed) = call(&fixture, json!({ "action": "list" })).await;
        let items = &listed["papers"][0]["items"];
        assert_eq!(items[0]["evidence"][0]["state"], "changed");
        assert_eq!(items[1]["evidence"][0]["state"], "current");

        for refused in [
            json!({ "action": "rename", "item": "Figure 9", "title": "Figure 1" }),
            json!({ "action": "move", "item": "Figure 2" }),
            json!({ "action": "remove", "item": "Figure 9" }),
            json!({ "action": "remove", "item": "Figure 2", "paper": "Another" }),
        ] {
            let (ok, answer) = call(&fixture, refused.clone()).await;
            assert!(!ok, "{refused}: {answer}");
        }
        assert_eq!(
            fixture.store.list_publications("p1").await.unwrap().len(),
            1
        );

        let (ok, left) = call(
            &fixture,
            json!({ "action": "remove", "item": "Figure 1. Survival" }),
        )
        .await;
        assert!(ok, "{left}");
        assert_eq!(titles(&left), ["Figure 1"]);
        assert!(fixture.root.join("figures/two.png").is_file());
    }

    #[tokio::test]
    async fn a_derivation_is_graded_from_the_records_and_kept_with_its_figure() {
        let fixture = fixture().await;
        std::fs::write(fixture.root.join("figures/fig1.png"), b"png-bytes").unwrap();
        for (path, item, kind) in [
            ("figures/fig1.png", "Figure 1", "figure"),
            ("figures/fig1.png", "Methods", "methods"),
        ] {
            let (ok, set) = call(
                &fixture,
                json!({ "action": "set", "path": path, "paper": "Paper", "item": item, "item_kind": kind }),
            )
            .await;
            assert!(ok, "{set}");
        }

        // Nothing on record made the file, whatever the assistant thinks.
        let (ok, first) = call(&fixture, json!({ "action": "derive", "item": "Figure 1" })).await;
        assert!(ok, "{first}");
        assert_eq!(first["level"], "none");
        assert_eq!(first["gaps"][0]["code"], "step_missing");
        assert_eq!(first["gaps"][0]["about"], "figures/fig1.png");
        assert_eq!(first["item"]["title"], "Figure 1");

        let (ok, stated) = call(
            &fixture,
            json!({
                "action": "derive",
                "item": "figure 1",
                "steps": [{ "file": "figures/fig1.png", "does": "Exported from the microscope software" }],
                "open": ["The scale bar length is not recorded"],
            }),
        )
        .await;
        assert!(ok, "{stated}");
        // Saying how it was made does not make it verified.
        assert_eq!(stated["level"], "stated");
        assert_eq!(stated["steps"][0]["backed"], "asserted");
        assert_eq!(stated["gaps"][0]["code"], "step_asserted");
        assert_eq!(
            stated["open_points"],
            json!(["The scale bar length is not recorded"])
        );

        let (_, listed) = call(&fixture, json!({ "action": "list" })).await;
        let items = listed["papers"][0]["items"].as_array().unwrap();
        assert_eq!(items[0]["derivation"], "stated, 1 gaps");
        assert_eq!(items[1]["derivation"], Value::Null);
        // Renaming the figure keeps what is known about it.
        let (ok, _) = call(
            &fixture,
            json!({ "action": "rename", "item": "Figure 1", "title": "Figure 1. Cells" }),
        )
        .await;
        assert!(ok);
        let draft = only_draft(&fixture).await;
        let kept = fixture
            .store
            .list_publication_items(&draft.id)
            .await
            .unwrap();
        assert!(paper_derivation::read(&kept[0]).is_some());

        for refused in [
            json!({ "action": "derive" }),
            json!({ "action": "derive", "item": "Figure 9" }),
            json!({ "action": "derive", "item": "Methods" }),
            json!({ "action": "derive", "item": "Figure 1. Cells", "steps": "exported" }),
            json!({ "action": "derive", "item": "Figure 1. Cells", "origins": [{ "path": "data/raw.czi" }] }),
        ] {
            let (ok, answer) = call(&fixture, refused.clone()).await;
            assert!(!ok, "{refused}: {answer}");
        }
    }

    #[tokio::test]
    async fn the_page_is_described_as_the_user_sees_it() {
        let fixture = fixture().await;
        let told = |revision: Option<String>| {
            let (store, root) = (fixture.store.clone(), fixture.root.clone());
            async move {
                page_context(&store, "p1", &root, revision.as_deref())
                    .await
                    .unwrap()
            }
        };
        assert!(told(None).await.contains("no paper yet"));

        std::fs::write(fixture.root.join("figures/one.png"), b"one").unwrap();
        call(
            &fixture,
            json!({ "action": "set", "path": "figures/one.png", "paper": "Paper", "item": "Figure 1" }),
        )
        .await;
        let revision = only_draft(&fixture).await.id;
        let shown = told(Some(revision.clone())).await;
        assert!(shown.contains("“Paper”"), "{shown}");
        assert!(
            shown.contains("- Figure 1 [figure]: figures/one.png; derivation not checked\n"),
            "{shown}"
        );
        assert!(shown.contains("view_image"));
        assert!(shown.contains("action `derive`"), "{shown}");
        call(&fixture, json!({ "action": "derive", "item": "Figure 1" })).await;
        assert!(
            told(Some(revision.clone()))
                .await
                .contains("- Figure 1 [figure]: figures/one.png; derivation none, 1 gaps\n"),
            "{shown}"
        );

        std::fs::write(fixture.root.join("figures/one.png"), b"ONE").unwrap();
        assert!(told(Some(revision.clone()))
            .await
            .contains("figures/one.png (changed since)"));

        // Another project's paper is never described.
        fixture.store.create_project("p2", "p2", "").await.unwrap();
        let other = page_context(&fixture.store, "p2", &fixture.root, Some(&revision))
            .await
            .unwrap();
        assert!(!other.contains("Figure 1 ["), "{other}");
        assert!(other.contains("no paper yet"));
    }
}
