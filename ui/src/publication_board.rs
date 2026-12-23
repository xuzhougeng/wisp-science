//! The paper's figures and tables at a glance, and the project's results
//! that could still join them.
//!
//! This is where a paper is put together at the end of a project: nothing
//! has to be registered first, one click puts a result into the paper, and a
//! figure that was made again since says so.

use crate::app_support::{
    compose_icon, fill_thumbnail, format_relative_time, load_file_content, parse_csv_text,
    ComposerReferenceChip, ModalArtifact,
};
use crate::bindings::invoke_checked;
use crate::dto::{
    PaperDerivationGapInfo, PaperDerivationHintInfo, PaperDerivationInfo, PaperDerivationPoint,
    PaperEnvironmentChangesInfo, PaperEnvironmentDifferenceInfo, PaperExportInfo, PaperResultInfo,
    PaperResultsInfo, PublicationEvidenceBinding, PublicationItemInfo, PublicationLineageInfo,
    PublicationWorkspaceInfo,
};
use crate::i18n::{t, tf, Locale};
use crate::paper_chat::PaperChat;
use crate::publication::{error_text, invoke_workspace, manuscript_rows};
use crate::research::relationships::{Focus, OpenRelationships};
use crate::text::{event_target_value, file_kind, format_bytes, unique_dom_id};
use leptos::*;
use serde_wasm_bindgen::to_value;
use wasm_bindgen::JsValue;

/// Opens a file large, with the images to step through beside it.
pub(crate) type OpenPreview = Callback<(ModalArtifact, Vec<ModalArtifact>)>;

/// What the page keeps while the board is drawn again after every change.
#[derive(Clone, Copy)]
pub(crate) struct BoardState {
    pub workspace: RwSignal<Option<PublicationWorkspaceInfo>>,
    pub publication_id: RwSignal<String>,
    pub revision_id: RwSignal<String>,
    pub selected_item_id: RwSignal<Option<String>>,
    pub busy: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
    pub offered: RwSignal<Option<PaperResultsInfo>>,
    pub query: RwSignal<String>,
    /// The item being renamed, and the title typed so far.
    pub renaming: RwSignal<Option<String>>,
    pub new_title: RwSignal<String>,
    /// The item whose removal waits for a second click.
    pub removing: RwSignal<Option<String>>,
    /// The last export, with the version it was made from.
    pub exported: RwSignal<Option<(String, PaperExportInfo)>>,
    /// The items whose derivation is being checked.
    pub checking: RwSignal<Vec<String>>,
    /// The items whose derivation is unfolded.
    pub derivation_open: RwSignal<Vec<String>>,
    /// The items whose check failed, with the files they had, so that it is
    /// not asked for again and again without anybody asking.
    unanswered: StoredValue<Vec<(String, Vec<String>)>>,
    /// Checks that came back and are not on the board yet, each with the
    /// files it is about.
    arrived: RwSignal<Vec<(Vec<String>, PaperDerivationInfo)>>,
    /// What the project's scripts suggest about the gaps on the board.
    pub hints: RwSignal<Vec<PaperDerivationHintInfo>>,
    pub on_preview: OpenPreview,
}

impl BoardState {
    pub(crate) fn new(
        workspace: RwSignal<Option<PublicationWorkspaceInfo>>,
        publication_id: RwSignal<String>,
        revision_id: RwSignal<String>,
        selected_item_id: RwSignal<Option<String>>,
        busy: RwSignal<bool>,
        error: RwSignal<Option<String>>,
        on_preview: OpenPreview,
    ) -> Self {
        Self {
            workspace,
            publication_id,
            revision_id,
            selected_item_id,
            busy,
            error,
            offered: create_rw_signal(None),
            query: create_rw_signal(String::new()),
            renaming: create_rw_signal(None),
            new_title: create_rw_signal(String::new()),
            removing: create_rw_signal(None),
            exported: create_rw_signal(None),
            checking: create_rw_signal(Vec::new()),
            derivation_open: create_rw_signal(Vec::new()),
            unanswered: store_value(Vec::new()),
            arrived: create_rw_signal(Vec::new()),
            hints: create_rw_signal(Vec::new()),
            on_preview,
        }
    }

    /// Closes what Escape closes on the board; false when nothing is open.
    pub(crate) fn close_topmost(&self) -> bool {
        if self.renaming.get_untracked().is_some() {
            self.renaming.set(None);
        } else if self.removing.get_untracked().is_some() {
            self.removing.set(None);
        } else {
            return false;
        }
        true
    }

    fn invoke(&self, command: &'static str, args: serde_json::Value) {
        self.removing.set(None);
        invoke_workspace(
            command,
            args,
            self.workspace,
            self.publication_id,
            self.revision_id,
            self.selected_item_id,
            self.busy,
            self.error,
            |_| {},
        );
    }

    fn change_item(&self, item: &str, change: &str, title: &str) {
        self.invoke(
            "change_paper_item",
            serde_json::json!({ "input": {
                "revisionId": self.revision_id.get_untracked(),
                "itemId": item,
                "change": change,
                "title": title,
            }}),
        );
    }

    /// Takes each of these files at the content it has now.
    fn refresh_files(self, mut bindings: Vec<String>) {
        let Some(binding) = bindings.pop() else {
            return;
        };
        invoke_workspace(
            "change_paper_evidence",
            serde_json::json!({ "bindingId": binding, "change": "refresh" }),
            self.workspace,
            self.publication_id,
            self.revision_id,
            self.selected_item_id,
            self.busy,
            self.error,
            move |done| {
                if done {
                    self.refresh_files(bindings);
                }
            },
        );
    }

    /// Reads again which results the paper does not use yet, whenever the
    /// paper changes.
    pub(crate) fn watch_offered(self) {
        let asked = store_value(0_u64);
        create_effect(move |_| {
            let wanted = self.workspace.with(|workspace| {
                let workspace = workspace.as_ref()?;
                match &workspace.revision {
                    // A finalized version takes no more results.
                    Some(revision) => {
                        (revision.state == "draft").then(|| Some(revision.id.clone()))
                    }
                    None => Some(None),
                }
            });
            asked.update_value(|asked| *asked += 1);
            let ask = asked.get_value();
            let Some(revision) = wanted else {
                self.offered.set(None);
                return;
            };
            spawn_local(async move {
                let args = to_value(&serde_json::json!({ "revisionId": revision }))
                    .unwrap_or(JsValue::UNDEFINED);
                let answer = invoke_checked("list_paper_results", args).await;
                if asked.try_get_value() != Some(ask) {
                    return;
                }
                match answer.map_err(error_text).and_then(|value| {
                    serde_wasm_bindgen::from_value::<PaperResultsInfo>(value)
                        .map_err(|error| error.to_string())
                }) {
                    Ok(offered) => self.offered.set(Some(offered)),
                    Err(message) => {
                        self.offered.set(Some(PaperResultsInfo::default()));
                        self.error.set(Some(message));
                    }
                }
            });
        });
    }

    /// Has these figures and tables of `revision` checked against the records
    /// as they are now; what the assistant stated before stands. The board
    /// stays usable meanwhile. `quiet` keeps a failure off the page, for a
    /// check nobody asked for.
    fn check_derivations(self, revision: String, items: Vec<String>, quiet: bool) {
        let items: Vec<String> = self.checking.with_untracked(|checking| {
            items
                .into_iter()
                .filter(|item| !checking.contains(item))
                .collect()
        });
        if items.is_empty() || revision.is_empty() {
            return;
        }
        let asked = revision.clone();
        let files_now = move |items: &[String]| -> Vec<Option<Vec<String>>> {
            self.workspace
                .try_with_untracked(|workspace| {
                    let shown = workspace.as_ref().filter(|workspace| {
                        workspace
                            .revision
                            .as_ref()
                            .is_some_and(|shown| shown.id == revision)
                    });
                    items
                        .iter()
                        .map(|item| shown.map(|workspace| item_files(workspace, item)))
                        .collect()
                })
                .unwrap_or_default()
        };
        let before = files_now(&items);
        self.checking
            .update(|checking| checking.extend(items.iter().cloned()));
        if !quiet {
            self.error.set(None);
        }
        spawn_local(async move {
            let args = to_value(&serde_json::json!({ "revisionId": asked, "itemIds": items }))
                .unwrap_or(JsValue::UNDEFINED);
            let answer = invoke_checked("check_paper_derivations", args)
                .await
                .map_err(error_text)
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<Vec<PaperDerivationInfo>>(value)
                        .map_err(|error| error.to_string())
                });
            self.checking
                .try_update(|checking| checking.retain(|item| !items.contains(item)));
            self.unanswered.try_update_value(|unanswered| {
                unanswered.retain(|(item, _)| !items.contains(item))
            });
            let checked = match answer {
                Ok(checked) => checked,
                Err(message) => {
                    self.unanswered.try_update_value(|unanswered| {
                        unanswered.extend(
                            items
                                .iter()
                                .cloned()
                                .zip(before)
                                .filter_map(|(item, files)| Some((item, files?))),
                        );
                    });
                    if !quiet {
                        self.error.try_set(Some(message));
                    }
                    return;
                }
            };
            // An item that took other files while this ran is left as it is:
            // the answer is about the earlier ones.
            let fresh: Vec<(Vec<String>, PaperDerivationInfo)> = items
                .iter()
                .zip(before)
                .zip(files_now(&items))
                .filter(|((_, before), now)| before == now)
                .filter_map(|((item, files), _)| {
                    let found = checked.iter().find(|found| &found.item_id == item)?;
                    Some((files?, found.clone()))
                })
                .collect();
            if !fresh.is_empty() {
                self.arrived.try_update(|arrived| arrived.extend(fresh));
            }
        });
    }

    /// Has a draft's figures and tables checked by themselves once they have
    /// files nobody checked: a result just added, a file taken again, or a
    /// paper from before this was done without asking.
    pub(crate) fn watch_derivations(self) {
        create_effect(move |_| {
            let (revision, wanted) = self.workspace.with(|workspace| {
                workspace
                    .as_ref()
                    .map_or_else(Default::default, |workspace| {
                        (
                            workspace
                                .revision
                                .as_ref()
                                .map(|revision| revision.id.clone())
                                .unwrap_or_default(),
                            unchecked(workspace),
                        )
                    })
            });
            let wanted: Vec<String> = self.unanswered.with_value(|unanswered| {
                wanted
                    .into_iter()
                    .filter(|entry| !unanswered.contains(entry))
                    .map(|(item, _)| item)
                    .collect()
            });
            self.check_derivations(revision, wanted, true);
        });
        // An answer draws the board again, which would take a title away from
        // under the person typing it: it waits until that is done.
        create_effect(move |_| {
            if self.renaming.with(Option::is_some) || self.arrived.with(Vec::is_empty) {
                return;
            }
            // Shown after this effect has run: an effect that writes what it
            // watches is not told of the next change.
            spawn_local(async move { self.show_arrived() });
        });
    }

    /// Opens the board on one figure or table: its derivation is unfolded, and
    /// its card is brought into sight once the board has it. An item the shown
    /// version does not have changes nothing.
    pub(crate) fn show_derivation(self, item: String) {
        self.derivation_open
            .update_untracked(|open| open.push(item.clone()));
        let asked = store_value(Some(item));
        create_effect(move |_| {
            if self.workspace.with(|workspace| workspace.is_none()) {
                return;
            }
            let Some(item) = asked.get_value() else {
                return;
            };
            asked.set_value(None);
            request_animation_frame(move || {
                if let Some(card) = document().get_element_by_id(&card_id(&item)) {
                    card.scroll_into_view();
                }
            });
        });
    }

    /// Asks what the project's scripts suggest about the gaps on the board,
    /// whenever those change. The scripts are read as they are now, so the
    /// answer is a hint beside a gap and nothing more. A failure shows
    /// nothing: the gaps stand without it.
    pub(crate) fn watch_hints(self) {
        let asked = store_value((String::new(), Vec::<(String, String, String)>::new()));
        create_effect(move |_| {
            let wanted = self.workspace.with(|workspace| {
                workspace
                    .as_ref()
                    .map_or_else(Default::default, |workspace| {
                        (
                            workspace
                                .revision
                                .as_ref()
                                .map(|revision| revision.id.clone())
                                .unwrap_or_default(),
                            hinted_gaps(workspace),
                        )
                    })
            });
            if asked.with_value(|asked| *asked == wanted) {
                return;
            }
            asked.set_value(wanted.clone());
            let (revision, gaps) = wanted;
            if gaps.is_empty() || revision.is_empty() {
                self.hints.set(Vec::new());
                return;
            }
            spawn_local(async move {
                let args = to_value(&serde_json::json!({ "revisionId": revision }))
                    .unwrap_or(JsValue::UNDEFINED);
                let hints = invoke_checked("paper_derivation_hints", args)
                    .await
                    .ok()
                    .and_then(|value| {
                        serde_wasm_bindgen::from_value::<Vec<PaperDerivationHintInfo>>(value).ok()
                    })
                    .unwrap_or_default();
                // The board may show other gaps by now.
                if asked.try_with_value(|asked| asked.0 == revision && asked.1 == gaps)
                    == Some(true)
                {
                    self.hints.try_set(hints);
                }
            });
        });
    }

    /// Records that the researcher confirms a point of an item's derivation,
    /// or takes that back, and shows what the host kept.
    fn confirm_point(self, item: String, point: PaperDerivationPoint, confirmed: bool) {
        let revision = self.revision_id.get_untracked();
        self.error.set(None);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({
                "revisionId": revision,
                "itemId": item,
                "point": point,
                "confirmed": confirmed,
            }))
            .unwrap_or(JsValue::UNDEFINED);
            let answer = invoke_checked("confirm_paper_derivation_point", args)
                .await
                .map_err(error_text)
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<Vec<PaperDerivationInfo>>(value)
                        .map_err(|error| error.to_string())
                });
            let found = match answer {
                Ok(all) => all.into_iter().find(|found| found.item_id == item),
                Err(message) => {
                    self.error.try_set(Some(message));
                    return;
                }
            };
            // Shown the way a check is, with the files it is about.
            let files = self
                .workspace
                .try_with_untracked(|workspace| {
                    workspace
                        .as_ref()
                        .filter(|workspace| {
                            workspace
                                .revision
                                .as_ref()
                                .is_some_and(|shown| shown.id == revision)
                        })
                        .map(|workspace| item_files(workspace, &item))
                })
                .flatten();
            if let Some(entry) = files.zip(found) {
                self.arrived.try_update(|arrived| arrived.push(entry));
            }
        });
    }

    fn show_arrived(self) {
        if self
            .renaming
            .try_with_untracked(Option::is_some)
            .unwrap_or(true)
        {
            return;
        }
        let arrived = self
            .arrived
            .try_update_untracked(std::mem::take)
            .unwrap_or_default();
        if arrived.is_empty() {
            return;
        }
        // The board is drawn again and is empty for a moment, which leaves
        // the page at its top: under a long derivation the person who just
        // confirmed its last line would be looking at the first card.
        let scrolled = scrolled_page().map(|page| page.scroll_top());
        self.workspace.try_update(|workspace| {
            let Some(workspace) = workspace else {
                return;
            };
            for (files, found) in arrived {
                if item_files(workspace, &found.item_id) == files {
                    workspace
                        .derivations
                        .retain(|kept| kept.item_id != found.item_id);
                    workspace.derivations.push(found);
                }
            }
        });
        if let Some(top) = scrolled.filter(|top| *top > 0) {
            let restore = move || {
                if let Some(page) = scrolled_page() {
                    page.set_scroll_top(top);
                }
            };
            restore();
            // Once more when the cards have their height.
            request_animation_frame(restore);
        }
    }

    fn export(self, locale: Locale) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        self.error.set(None);
        let revision = self.revision_id.get_untracked();
        spawn_local(async move {
            let args = to_value(&serde_json::json!({
                "revisionId": revision,
                "chinese": locale == Locale::Zh,
            }))
            .unwrap_or(JsValue::UNDEFINED);
            let answer = invoke_checked("export_paper", args)
                .await
                .map_err(error_text)
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<Option<PaperExportInfo>>(value)
                        .map_err(|error| error.to_string())
                });
            match answer {
                Ok(Some(info)) => self.exported.set(Some((revision, info))),
                // No folder was picked.
                Ok(None) => {}
                Err(message) => self.error.set(Some(message)),
            }
            self.busy.set(false);
        });
    }
}

/// How the large preview shows a file; `None` for one it cannot show.
fn preview_kind(name: &str) -> Option<&'static str> {
    match extension(name).as_str() {
        // The host hands a TIFF over as PNG.
        "TIF" | "TIFF" => Some("image"),
        _ => file_kind(name),
    }
}

/// What opens the file called `name` at `path` large, when it can be shown.
pub(crate) fn previewed(path: String, name: &str) -> Option<ModalArtifact> {
    preview_kind(name).map(|kind| (path, name.to_owned(), kind.to_owned()))
}

fn images(files: impl IntoIterator<Item = ModalArtifact>) -> Vec<ModalArtifact> {
    files
        .into_iter()
        .filter(|(_, _, kind)| kind == "image")
        .collect()
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_uppercase())
        .unwrap_or_default()
}

/// The first rows and columns of a table, as much as a card has room for.
fn glimpse(text: &str) -> Option<Vec<Vec<String>>> {
    let start: String = text.lines().take(12).collect::<Vec<_>>().join("\n");
    let table = parse_csv_text(&start)?;
    let row = |cells: Vec<String>| cells.into_iter().take(4).collect::<Vec<_>>();
    Some(
        std::iter::once(row(table.headers))
            .chain(table.rows.into_iter().take(6).map(row))
            .collect(),
    )
}

/// An image or a PDF's first page shown small, the start of a table where
/// there is room for it, and any other file by its type.
#[component]
fn Thumbnail(
    path: Option<String>,
    name: String,
    table: bool,
    /// Large enough to read the start of a table in.
    #[prop(optional)]
    roomy: bool,
) -> impl IntoView {
    let dom_id = unique_dom_id("paper-thumb");
    let rows = create_rw_signal(None::<Vec<Vec<String>>>);
    match (path, preview_kind(&name)) {
        (Some(path), Some("image" | "pdf")) => fill_thumbnail(path, dom_id.clone()),
        (Some(path), Some("csv")) if roomy => spawn_local(async move {
            let read = load_file_content(&path, Locale::En, Some(16 * 1024)).await;
            let start = read.ok().and_then(|file| glimpse(&file.text?));
            let _ = rows.try_set(start);
        }),
        _ => {}
    }
    view! {
        <span class="paper-thumb" id=dom_id aria-hidden="true">
            <span class="paper-thumb-type">
                {compose_icon(if table { "table" } else { "image" })}
                {extension(&name)}
            </span>
            {move || rows.get().map(|rows| view! {
                <table class="paper-thumb-table">
                    {rows.into_iter().map(|cells| view! {
                        <tr>{cells.into_iter().map(|cell| view! { <td>{cell}</td> }).collect_view()}</tr>
                    }).collect_view()}
                </table>
            })}
        </span>
    }
}

/// Attaches a result to the conversation beside the page.
fn ask_button(locale: Locale, name: &str, result: ComposerReferenceChip) -> View {
    let chat = expect_context::<PaperChat>();
    let label = tf(locale, "publication.chat.ask_about", &[("name", name)]);
    view! {
        <button type="button" class="icon-btn" data-testid="paper-ask"
            title=label.clone() aria-label=label
            on:click=move |_| chat.ask_about(result.clone())>
            {compose_icon("chat")}
        </button>
    }
    .into_view()
}

/// What a figure or table still needs before the paper can go out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// It has no file yet.
    Empty,
    /// A file was made again since it was put into the paper.
    Changed,
    /// What a file was made from changed since, and the file did not.
    Outdated,
    /// Nothing recorded says how a file was made.
    Unrecorded,
    /// A file left the project folder; the paper keeps its copy.
    Missing,
    Likely,
    Exact,
}

impl Standing {
    fn needs_work(self) -> bool {
        matches!(
            self,
            Self::Empty | Self::Changed | Self::Outdated | Self::Unrecorded
        )
    }

    fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Changed => "changed",
            Self::Outdated => "outdated",
            Self::Unrecorded => "unrecorded",
            Self::Missing => "missing",
            Self::Likely => "likely",
            Self::Exact => "exact",
        }
    }
}

#[derive(Clone, PartialEq)]
struct Card {
    item: PublicationItemInfo,
    /// The file that stands for it, the one that can be shown first.
    file: Option<(PublicationEvidenceBinding, Option<PublicationLineageInfo>)>,
    names: Vec<String>,
    /// The files that can be shown large, at the content the paper keeps.
    shown: Vec<ModalArtifact>,
    changed: Vec<String>,
    /// What its files were made from that changed since.
    changed_inputs: Vec<String>,
    standing: Standing,
    /// How it was derived, where the assistant had that checked.
    derivation: Option<PaperDerivationInfo>,
    first: bool,
    last: bool,
}

/// What the records lack, then what the assistant itself is unsure of.
fn gaps_by_source(
    derivation: &PaperDerivationInfo,
) -> (Vec<PaperDerivationGapInfo>, Vec<PaperDerivationGapInfo>) {
    derivation
        .gaps
        .iter()
        .cloned()
        .partition(|gap| gap.by != "assistant")
}

fn is_on_board(kind: &str) -> bool {
    matches!(kind, "figure" | "table" | "supplement")
}

/// The files an item has in the paper, each by its exact content.
fn item_files(workspace: &PublicationWorkspaceInfo, item: &str) -> Vec<String> {
    let mut files: Vec<String> = workspace
        .bindings
        .iter()
        .filter(|binding| {
            binding.item_id.as_deref() == Some(item)
                && binding.source_kind == "artifact_version"
                && binding.selection_state == "selected"
        })
        .map(|binding| binding.source_id.clone())
        .collect();
    files.sort_unstable();
    files
}

/// The figures and tables of a draft whose derivation was never checked, or
/// was checked for other files than they have now, each with its files. One
/// without a file has nothing to derive.
fn unchecked(workspace: &PublicationWorkspaceInfo) -> Vec<(String, Vec<String>)> {
    let draft = workspace
        .revision
        .as_ref()
        .is_some_and(|revision| revision.state == "draft");
    if !draft {
        return Vec::new();
    }
    workspace
        .items
        .iter()
        .filter(|item| is_on_board(&item.kind))
        .filter(|item| {
            workspace
                .derivations
                .iter()
                .find(|derivation| derivation.item_id == item.id)
                .is_none_or(|derivation| derivation.stale)
        })
        .map(|item| (item.id.clone(), item_files(workspace, &item.id)))
        .filter(|(_, files)| !files.is_empty())
        .collect()
}

/// The gaps the project's scripts may have something to say about: item,
/// code and subject of each.
fn hinted_gaps(workspace: &PublicationWorkspaceInfo) -> Vec<(String, String, String)> {
    workspace
        .derivations
        .iter()
        .flat_map(|derivation| {
            derivation
                .gaps
                .iter()
                .filter(|gap| {
                    gap.by != "assistant"
                        && matches!(
                            gap.code.as_str(),
                            "step_missing" | "input_unexplained" | "script_inputs_unknown"
                        )
                })
                .map(|gap| {
                    (
                        derivation.item_id.clone(),
                        gap.code.clone(),
                        gap.subject.clone(),
                    )
                })
        })
        .collect()
}

/// A hint in words: which script, and what it reads or writes.
fn hint_text(locale: Locale, hint: &PaperDerivationHintInfo) -> String {
    let files = hint.files.join(", ");
    let key = match (hint.kind.as_str(), hint.files.is_empty()) {
        ("written_by", true) => "publication.derivation.hint.written_by",
        ("written_by", false) => "publication.derivation.hint.written_by_from",
        _ => "publication.derivation.hint.script_reads",
    };
    tf(
        locale,
        key,
        &[
            ("script", &hint.script),
            ("line", &hint.line.to_string()),
            ("files", &files),
        ],
    )
}

fn cards(workspace: &PublicationWorkspaceInfo) -> Vec<Card> {
    let rows: Vec<PublicationItemInfo> = manuscript_rows(&workspace.items)
        .into_iter()
        .map(|(item, _)| item)
        .filter(|item| is_on_board(&item.kind))
        .collect();
    let lineage_of = |binding: &PublicationEvidenceBinding| {
        workspace
            .lineage
            .iter()
            .find(|lineage| lineage.binding_id == binding.id)
            .cloned()
    };
    let file_of = |binding: &PublicationEvidenceBinding| {
        workspace
            .evidence_files
            .iter()
            .find(|file| file.binding_id == binding.id)
    };
    let state_of =
        |binding: &PublicationEvidenceBinding| file_of(binding).map(|file| file.state.as_str());
    rows.iter()
        .map(|item| {
            let beside: Vec<&PublicationItemInfo> = rows
                .iter()
                .filter(|other| {
                    other.kind == item.kind && other.parent_item_id == item.parent_item_id
                })
                .collect();
            let mut files: Vec<_> = workspace
                .bindings
                .iter()
                .filter(|binding| {
                    binding.item_id.as_deref() == Some(&item.id)
                        && binding.source_kind == "artifact_version"
                        && binding.selection_state == "selected"
                })
                .map(|binding| (binding.clone(), lineage_of(binding)))
                .collect();
            let name = |lineage: &Option<PublicationLineageInfo>| {
                lineage
                    .as_ref()
                    .map(|lineage| lineage.source_label.clone())
                    .unwrap_or_default()
            };
            files.sort_by_key(|(_, lineage)| match preview_kind(&name(lineage)) {
                Some("image") => 0,
                Some("pdf") => 1,
                _ => 2,
            });
            let changed: Vec<String> = files
                .iter()
                .filter(|(binding, _)| state_of(binding) == Some("changed"))
                .map(|(binding, _)| binding.id.clone())
                .collect();
            // One figure in two formats names an input once.
            let mut changed_inputs: Vec<String> = Vec::new();
            for input in files
                .iter()
                .filter_map(|(binding, _)| file_of(binding))
                .flat_map(|file| &file.changed_inputs)
            {
                if !changed_inputs.contains(input) {
                    changed_inputs.push(input.clone());
                }
            }
            let recorded = |lineage: &Option<PublicationLineageInfo>| {
                lineage.as_ref().is_some_and(|lineage| {
                    lineage.producing_run_id.is_some() || lineage.producing_execution_id.is_some()
                })
            };
            let standing = if files.is_empty() {
                Standing::Empty
            } else if !changed.is_empty() {
                Standing::Changed
            } else if !changed_inputs.is_empty() {
                Standing::Outdated
            } else if files.iter().any(|(_, lineage)| !recorded(lineage)) {
                Standing::Unrecorded
            } else if files
                .iter()
                .any(|(binding, _)| state_of(binding) == Some("missing"))
            {
                Standing::Missing
            } else if files.iter().all(|(_, lineage)| {
                lineage
                    .as_ref()
                    .is_some_and(|lineage| lineage.quality == "exact")
            }) {
                Standing::Exact
            } else {
                Standing::Likely
            };
            Card {
                first: beside.first().is_some_and(|other| other.id == item.id),
                last: beside.last().is_some_and(|other| other.id == item.id),
                names: files.iter().map(|(_, lineage)| name(lineage)).collect(),
                shown: files
                    .iter()
                    .filter_map(|(binding, lineage)| {
                        previewed(
                            format!("artifact-version:{}", binding.source_id),
                            &name(lineage),
                        )
                    })
                    .collect(),
                file: files.into_iter().next(),
                derivation: workspace
                    .derivations
                    .iter()
                    .find(|derivation| derivation.item_id == item.id)
                    .cloned(),
                item: item.clone(),
                changed,
                changed_inputs,
                standing,
            }
        })
        .collect()
}

/// The changed inputs as a card names them: the first, and how many more.
fn input_names(locale: Locale, inputs: &[String]) -> String {
    let Some(first) = inputs.first() else {
        return String::new();
    };
    let name = first.rsplit('/').next().unwrap_or(first);
    match inputs.len() - 1 {
        0 => name.to_owned(),
        more => format!(
            "{name} {}",
            tf(
                locale,
                "publication.board.more_files",
                &[("n", &more.to_string())]
            )
        ),
    }
}

/// Where a file came from, in one line.
fn made_by(locale: Locale, lineage: &PublicationLineageInfo) -> Option<String> {
    if lineage.producing_run_id.is_none() && lineage.producing_execution_id.is_none() {
        return None;
    }
    let counts = tf(
        locale,
        "publication.board.counts",
        &[
            ("code", &lineage.code_snapshot_count.to_string()),
            ("inputs", &lineage.run_input_count.to_string()),
        ],
    );
    let title = lineage
        .producing_run_title
        .clone()
        .or_else(|| lineage.producing_session_title.clone());
    Some(match title {
        Some(title) => format!("{title} · {counts}"),
        None => counts,
    })
}

#[component]
pub(crate) fn PaperBoard(
    locale: ReadSignal<Locale>,
    state: BoardState,
    /// The workspace this drawing of the board shows.
    current: PublicationWorkspaceInfo,
    on_show_sources: Callback<Option<String>>,
) -> impl IntoView {
    let draft = current
        .revision
        .as_ref()
        .is_some_and(|revision| revision.state == "draft");
    let cards = cards(&current);
    let attention = cards
        .iter()
        .filter(|card| card.standing.needs_work())
        .count();
    let elsewhere = current
        .bindings
        .iter()
        .filter(|binding| {
            !cards
                .iter()
                .any(|card| binding.item_id.as_deref() == Some(&card.item.id))
        })
        .count();
    let exportable = cards.iter().any(|card| card.file.is_some());
    let total = cards.len();
    let targets: Vec<(String, String)> = cards
        .iter()
        .map(|card| (card.item.id.clone(), card.item.title.clone()))
        .collect();
    let empty = cards.is_empty();
    let album = store_value(images(
        cards.iter().flat_map(|card| card.shown.iter().cloned()),
    ));

    view! {
        <section class="paper-board" data-testid="paper-board">
            <div class="paper-board-head">
                <div>
                    <h3>{t(locale.get(), "publication.board.title")}</h3>
                    <p class="publication-help" data-testid="paper-board-summary">
                        {if empty {
                            t(locale.get(), if draft { "publication.board.empty" } else { "publication.board.empty_final" })
                        } else if attention == 0 {
                            tf(locale.get(), "publication.board.summary_ready", &[("total", &total.to_string())])
                        } else {
                            tf(locale.get(), "publication.board.summary", &[
                                ("total", &total.to_string()), ("attention", &attention.to_string()),
                            ])
                        }}
                    </p>
                </div>
                <button type="button" class="primary" data-testid="export-paper"
                    disabled=move || state.busy.get() || !exportable
                    title=t(locale.get(), "publication.board.export_hint")
                    on:click=move |_| state.export(locale.get_untracked())>
                    {compose_icon("external-link")}{t(locale.get(), "publication.board.export")}
                </button>
            </div>
            {move || state.exported.get()
                .filter(|(revision, _)| *revision == state.revision_id.get())
                .map(|(_, info)| export_result(locale.get(), state, info))}
            {(!empty).then(|| view! {
                <div class="paper-cards">
                    {cards.into_iter().map(|card| paper_card(locale.get(), state, card, album, draft, on_show_sources)).collect_view()}
                </div>
            })}
            {(elsewhere > 0).then(|| view! {
                <button type="button" class="paper-board-link"
                    on:click=move |_| on_show_sources.call(None)>
                    {tf(locale.get(), "publication.board.elsewhere", &[("n", &elsewhere.to_string())])}
                </button>
            })}
            {draft.then(|| view! { <Pool locale=locale state=state targets=targets /> })}
        </section>
    }
}

fn export_result(locale: Locale, state: BoardState, info: PaperExportInfo) -> View {
    view! {
        <section class="paper-export" role="status" data-testid="paper-export-result">
            <div>
                <strong>{tf(locale, "publication.export.done", &[
                    ("items", &info.items.to_string()), ("files", &info.files.to_string()),
                ])}</strong>
                <code>{info.folder}</code>
                {(!info.issues.is_empty()).then(|| view! {
                    <p>{t(locale, "publication.export.check")}</p>
                    <ul>
                        {info.issues.into_iter().map(|issue| view! {
                            <li data-issue=issue.kind.clone()>{tf(
                                locale,
                                &format!("publication.export.issue.{}", issue.kind),
                                &[("item", &issue.item), ("file", issue.file.as_deref().unwrap_or_default())],
                            )}</li>
                        }).collect_view()}
                    </ul>
                })}
            </div>
            <button type="button" class="icon-btn"
                title=t(locale, "publication.export.dismiss")
                aria-label=t(locale, "publication.export.dismiss")
                on:click=move |_| state.exported.set(None)>
                {compose_icon("close")}
            </button>
        </section>
    }
    .into_view()
}

fn paper_card(
    locale: Locale,
    state: BoardState,
    card: Card,
    album: StoredValue<Vec<ModalArtifact>>,
    draft: bool,
    on_show_sources: Callback<Option<String>>,
) -> View {
    let Card {
        item,
        file,
        names,
        shown,
        changed,
        changed_inputs,
        standing,
        derivation,
        first,
        last,
    } = card;
    // The figure's file, to look up in the relationship view.
    let traced = file.as_ref().map(|(binding, lineage)| Focus {
        version_id: binding.source_id.clone(),
        path: lineage.as_ref().and_then(|lineage| lineage.path.clone()),
        name: names.first().cloned().unwrap_or_default(),
    });
    let derivation = derivation_view(locale, state, &item.id, derivation, traced, draft);
    let id = store_value(item.id.clone());
    let title = store_value(item.title.clone());
    let changed = store_value(changed);
    let source = file
        .as_ref()
        .and_then(|(_, lineage)| lineage.as_ref())
        .and_then(|lineage| made_by(locale, lineage));
    let name = names.first().cloned().unwrap_or_default();
    let thumbnail = file
        .as_ref()
        .map(|(binding, _)| format!("artifact-version:{}", binding.source_id));
    // A file only a run has kept is named in what the assistant is told.
    let ask = file
        .as_ref()
        .and_then(|(_, lineage)| lineage.as_ref()?.path.clone())
        .map(|path| {
            ask_button(
                locale,
                &item.title,
                ComposerReferenceChip::FilePath { path },
            )
        });
    let renaming = move || state.renaming.get().as_deref() == Some(id.get_value().as_str());
    let removing = move || state.removing.get().as_deref() == Some(id.get_value().as_str());
    let rename = move || {
        let wanted = state.new_title.get_untracked().trim().to_owned();
        if state.busy.get_untracked() || wanted.is_empty() {
            return;
        }
        state.renaming.set(None);
        if wanted != title.get_value() {
            state.change_item(&id.get_value(), "rename", &wanted);
        }
    };
    let shown = shown.into_iter().next();
    let face_label = match shown {
        Some(_) => tf(locale, "publication.preview.open", &[("name", &item.title)]),
        None => format!(
            "{} — {}",
            item.title,
            t(locale, "publication.board.sources")
        ),
    };
    let input_id = unique_dom_id("paper-title");
    let label_for = input_id.clone();
    view! {
        <article class="paper-card" data-testid="paper-card" id=card_id(&item.id) data-item-id=item.id.clone()
            data-standing=standing.name()>
            <button type="button" class="paper-card-face" data-testid="paper-card-face"
                title=face_label.clone() aria-label=face_label
                on:click=move |_| match shown.clone() {
                    Some(file) => state.on_preview.call((file, album.get_value())),
                    None => on_show_sources.call(Some(id.get_value())),
                }>
                <Thumbnail path=thumbnail name=name.clone() table=item.kind == "table" roomy=true />
            </button>
            <div class="paper-card-body">
                {move || if renaming() {
                    let input_id = input_id.clone();
                    let label_for = label_for.clone();
                    let title_input = create_node_ref::<html::Input>();
                    title_input.on_load(|input| {
                        let _ = input.on_mount(|input| {
                            let _ = input.focus();
                            input.select();
                        });
                    });
                    view! {
                        <form class="paper-card-rename" on:submit=move |event| { event.prevent_default(); rename(); }>
                            <label class="sr-only" for=label_for>{t(locale, "publication.board.rename")}</label>
                            <input type="text" id=input_id node_ref=title_input prop:value=move || state.new_title.get()
                                on:input=move |event| state.new_title.set(event_target_value(&event)) />
                            <button type="submit" class="primary"
                                disabled=move || state.busy.get() || state.new_title.get().trim().is_empty()>
                                {t(locale, "publication.board.rename_save")}
                            </button>
                        </form>
                    }.into_view()
                } else {
                    view! { <h4>{title.get_value()}</h4> }.into_view()
                }}
                {(!name.is_empty()).then(|| view! {
                    <p class="paper-card-file" title=names.join("\n")>
                        {name}
                        {(names.len() > 1).then(|| view! {
                            <span>{tf(locale, "publication.board.more_files", &[("n", &(names.len() - 1).to_string())])}</span>
                        })}
                    </p>
                })}
                {(!names.is_empty()).then(|| {
                    let sources = t(locale, "publication.board.sources");
                    view! {
                        <button type="button" class="paper-card-source" title=sources.clone()
                            aria-label=source.as_ref().map_or_else(
                                || sources.clone(), |source| format!("{source} — {sources}"),
                            )
                            on:click=move |_| on_show_sources.call(Some(id.get_value()))>
                            {source.unwrap_or(sources)}
                        </button>
                    }
                })}
                {if standing == Standing::Changed && draft {
                    view! {
                        <button type="button" class="paper-standing is-changed" data-testid="paper-refresh"
                            disabled=move || state.busy.get()
                            on:click=move |_| state.refresh_files(changed.get_value())>
                            {compose_icon("refresh")}{t(locale, "publication.board.standing.changed")}
                        </button>
                    }.into_view()
                } else {
                    view! {
                        <span class=format!("paper-standing is-{}", standing.name())
                            title=tf(locale, &format!("publication.board.hint.{}", standing.name()),
                                &[("files", &changed_inputs.join(", "))])>
                            {tf(locale, &format!("publication.board.standing.{}", standing.name()),
                                &[("files", &input_names(locale, &changed_inputs))])}
                        </span>
                    }.into_view()
                }}
                {derivation}
            </div>
            {draft.then(|| view! {
                <div class="paper-card-tools">
                    {move || if removing() {
                        view! {
                            <span>{t(locale, "publication.board.remove_confirm")}</span>
                            <button type="button" class="secondary" on:click=move |_| state.removing.set(None)>
                                {t(locale, "publication.cancel")}
                            </button>
                            <button type="button" class="primary" data-testid="paper-remove-confirm"
                                disabled=move || state.busy.get()
                                on:click=move |_| state.change_item(&id.get_value(), "remove", "")>
                                {t(locale, "publication.board.remove_action")}
                            </button>
                        }.into_view()
                    } else {
                        view! {
                            {[
                                ("arrow-up", "move_up", "publication.board.move_up", first),
                                ("arrow-down", "move_down", "publication.board.move_down", last),
                            ].into_iter().map(|(icon, change, label, at_end)| view! {
                                <button type="button" class="icon-btn" data-change=change
                                    title=t(locale, label) aria-label=t(locale, label)
                                    disabled=move || state.busy.get() || at_end
                                    on:click=move |_| state.change_item(&id.get_value(), change, "")>
                                    {compose_icon(icon)}
                                </button>
                            }).collect_view()}
                            <button type="button" class="icon-btn" data-change="rename"
                                title=t(locale, "publication.board.rename")
                                aria-label=t(locale, "publication.board.rename")
                                on:click=move |_| {
                                    state.new_title.set(title.get_value());
                                    state.renaming.set(Some(id.get_value()));
                                }>
                                {compose_icon("edit")}
                            </button>
                            <button type="button" class="icon-btn" data-change="remove"
                                title=t(locale, "publication.board.remove")
                                aria-label=t(locale, "publication.board.remove")
                                on:click=move |_| state.removing.set(Some(id.get_value()))>
                                {compose_icon("trash")}
                            </button>
                        }.into_view()
                    }}
                    {ask}
                </div>
            })}
        </article>
    }
    .into_view()
}

/// The page-wide name of an item's card, for a jump from another page.
/// Python and R as they are written.
fn language_name(language: &str) -> String {
    match language {
        "python" => "Python".to_owned(),
        "r" => "R".to_owned(),
        other => other.to_owned(),
    }
}

/// What differs, and its value in each environment of the language in their
/// order: `Python scanpy`, `1.10.1 / 1.9.6`.
fn difference_text(locale: Locale, difference: &PaperEnvironmentDifferenceInfo) -> (String, String) {
    let language = language_name(&difference.language);
    let subject = match difference.part.as_str() {
        "interpreter" => language,
        "platform" => tf(
            locale,
            "publication.derivation.environments.platform",
            &[("language", &language)],
        ),
        _ => format!("{language} {}", difference.name),
    };
    let values: Vec<&str> = difference
        .values
        .iter()
        .map(|value| if value.is_empty() { "\u{2014}" } else { value })
        .collect();
    (subject, values.join(" / "))
}

/// The environments the steps ran in, and what differs between them.
fn environments_view(locale: Locale, changes: PaperEnvironmentChangesInfo) -> View {
    let more = changes.more;
    view! {
        <div class="paper-derivation-environments" data-testid="paper-derivation-environments">
            <h5>{t(locale, "publication.derivation.environments.title")}</h5>
            <ol>
                {changes.environments.into_iter().map(|environment| {
                    let mut steps = environment.steps.join(", ");
                    if environment.more_steps > 0 {
                        steps = tf(locale, "publication.derivation.environments.more_steps",
                            &[("steps", &steps), ("n", &environment.more_steps.to_string())]);
                    }
                    let name = [
                        Some(format!("{} {}", language_name(&environment.language), environment.version)),
                        Some(environment.platform).filter(|platform| !platform.is_empty()),
                    ].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                    view! { <li><span>{name}</span><code>{steps}</code></li> }
                }).collect_view()}
            </ol>
            <h5>{t(locale, "publication.derivation.environments.differs")}</h5>
            <ul data-testid="paper-derivation-differences">
                {changes.differences.iter().map(|difference| {
                    let (subject, values) = difference_text(locale, difference);
                    view! { <li data-part=difference.part.clone()><code>{subject}</code>" "{values}</li> }
                }).collect_view()}
                {(more > 0).then(|| view! {
                    <li>{tf(locale, "publication.derivation.environments.more", &[("n", &more.to_string())])}</li>
                })}
            </ul>
            <p>{t(locale, "publication.derivation.environments.note")}</p>
        </div>
    }
    .into_view()
}

/// How many of a derivation's starting points and of the points the
/// assistant raised the researcher confirmed, and how many there are.
fn confirmed_of(derivation: &PaperDerivationInfo) -> (usize, usize) {
    let points: Vec<bool> = derivation
        .premises
        .iter()
        .map(|premise| premise.confirmed_at.is_some())
        .chain(
            derivation
                .gaps
                .iter()
                .filter(|gap| gap.by == "assistant")
                .map(|gap| gap.confirmed_at.is_some()),
        )
        .collect();
    (
        points.iter().filter(|confirmed| **confirmed).count(),
        points.len(),
    )
}

/// Whether the researcher confirmed a point, and in a draft the button that
/// confirms it or takes that back. Only this confirms: a check never does.
fn confirm_view(
    locale: Locale,
    state: BoardState,
    item: StoredValue<String>,
    point: PaperDerivationPoint,
    confirmed_at: Option<i64>,
    draft: bool,
) -> View {
    let hint = t(
        locale,
        match point {
            PaperDerivationPoint::Premise { .. } => "publication.derivation.confirm_hint.premise",
            PaperDerivationPoint::OpenPoint { .. } => "publication.derivation.confirm_hint.open",
        },
    );
    let confirmed = confirmed_at.is_some();
    let mark = match confirmed_at {
        Some(at) => tf(
            locale,
            "publication.derivation.confirmed",
            &[("when", &format_relative_time(at, locale))],
        ),
        None => t(locale, "publication.derivation.unconfirmed"),
    };
    view! {
        <span class="paper-derivation-confirm" data-confirmed=confirmed.to_string()
            data-testid="paper-derivation-confirm">
            // In a draft the button says that it is not confirmed yet.
            {(confirmed || !draft).then(|| view! { <em title=hint.clone()>{mark}</em> })}
            {draft.then(|| view! {
                <button type="button" class="paper-derivation-check"
                    data-testid=if confirmed { "paper-derivation-unconfirm" } else { "paper-derivation-confirm-point" }
                    title=hint.clone()
                    on:click=move |_| state.confirm_point(item.get_value(), point.clone(), !confirmed)>
                    {t(locale, if confirmed {
                        "publication.derivation.unconfirm"
                    } else {
                        "publication.derivation.confirm"
                    })}
                </button>
            })}
        </span>
    }
    .into_view()
}

/// The page the board scrolls in, as it is in the document now.
fn scrolled_page() -> Option<web_sys::Element> {
    document()
        .query_selector(".publication-page")
        .ok()
        .flatten()
}

fn card_id(item: &str) -> String {
    format!("paper-card-{item}")
}

/// How far the records carry a figure back to its starting data, with what
/// is missing. The level comes from the host's check, never from here.
fn derivation_view(
    locale: Locale,
    state: BoardState,
    item: &str,
    derivation: Option<PaperDerivationInfo>,
    traced: Option<Focus>,
    draft: bool,
) -> View {
    let has_file = traced.is_some();
    // Absent where the page stands alone, as in a test.
    let relationships = use_context::<OpenRelationships>().zip(traced);
    let id = store_value(item.to_owned());
    let checking = move || {
        state
            .checking
            .with(|checking| checking.contains(&id.get_value()))
    };
    let check = move |_| {
        state.check_derivations(
            state.revision_id.get_untracked(),
            vec![id.get_value()],
            false,
        )
    };
    let Some(derivation) = derivation else {
        return has_file
            .then(|| {
                view! {
                    <div class="paper-derivation-unchecked">
                        <span class="paper-derivation is-unchecked" data-testid="paper-derivation"
                            data-level="unchecked"
                            title=t(locale, "publication.derivation.unchecked_hint")>
                            {move || t(locale, if checking() {
                                "publication.derivation.checking"
                            } else {
                                "publication.derivation.unchecked"
                            })}
                        </span>
                        {draft.then(|| view! {
                            <button type="button" class="paper-derivation-check"
                                data-testid="paper-derivation-check"
                                hidden=checking on:click=check>
                                {t(locale, "publication.derivation.check")}
                            </button>
                        })}
                    </div>
                }
            })
            .into_view();
    };
    // The board is drawn again after every change, a check among them.
    let unfolded = state
        .derivation_open
        .with_untracked(|open| open.contains(&id.get_value()));
    // The event comes later than the click, when this card may be gone.
    let unfolding = item.to_owned();
    let unfold = move |event: ev::Event| {
        let shown = event_target::<web_sys::Element>(&event).has_attribute("open");
        state.derivation_open.try_update_untracked(|open| {
            open.retain(|item| *item != unfolding);
            if shown {
                open.push(unfolding.clone());
            }
        });
    };
    let checked_at = Some(format_relative_time(derivation.checked_at, locale))
        .filter(|when| !when.is_empty())
        .map(|when| {
            tf(
                locale,
                "publication.derivation.checked_at",
                &[("when", &when)],
            )
        });
    let (missing, open) = gaps_by_source(&derivation);
    let count = if missing.is_empty() {
        t(locale, "publication.derivation.no_gaps")
    } else {
        tf(
            locale,
            "publication.derivation.gaps",
            &[("n", &missing.len().to_string())],
        )
    };
    let level = derivation.level.clone();
    let (confirmed, points) = confirmed_of(&derivation);
    view! {
        <details class="paper-derivation" data-testid="paper-derivation"
            data-level=level.clone() data-stale=derivation.stale.to_string()
            data-checking=move || checking().to_string()
            open=unfolded on:toggle=unfold>
            <summary title=t(locale, &format!("publication.derivation.level_hint.{level}"))>
                {compose_icon("research-trail")}
                <span>{t(locale, &format!("publication.derivation.level.{level}"))}</span>
                {derivation.environments.is_some().then(|| view! {
                    <span class="paper-derivation-environment" data-testid="paper-derivation-environment"
                        title=t(locale, "publication.derivation.environments.flag_hint")>
                        {t(locale, "publication.derivation.environments.flag")}
                    </span>
                })}
                <span class="paper-derivation-count" data-testid="paper-derivation-count">{count}</span>
                {(points > 0).then(|| view! {
                    <span class="paper-derivation-count" data-testid="paper-derivation-confirmed-count"
                        title=t(locale, "publication.derivation.confirmed_count_hint")>
                        {tf(locale, "publication.derivation.confirmed_count", &[
                            ("n", &confirmed.to_string()),
                            ("m", &points.to_string()),
                        ])}
                    </span>
                })}
            </summary>
            <div class="paper-derivation-body">
                <div class="paper-derivation-checked">
                    <span data-testid="paper-derivation-checked">{checked_at}</span>
                    {relationships.map(|(open, file)| view! {
                        <button type="button" class="paper-derivation-check"
                            data-testid="paper-derivation-relationships"
                            title=t(locale, "publication.derivation.relationships_hint")
                            on:click=move |_| open.0.call(file.clone())>
                            {t(locale, "publication.derivation.relationships")}
                        </button>
                    })}
                    {draft.then(|| view! {
                        <button type="button" class="paper-derivation-check"
                            data-testid="paper-derivation-check"
                            disabled=checking on:click=check>
                            {move || t(locale, if checking() {
                                "publication.derivation.checking"
                            } else {
                                "publication.derivation.recheck"
                            })}
                        </button>
                    })}
                </div>
                {derivation.stale.then(|| view! {
                    <div class="paper-derivation-stale" data-testid="paper-derivation-stale">
                        {t(locale, "publication.derivation.stale")}
                    </div>
                })}
                {(!missing.is_empty()).then(|| view! {
                    <div>
                        <h5>{t(locale, "publication.derivation.missing")}</h5>
                        <ul data-testid="paper-derivation-missing">
                            {missing.into_iter().map(|gap| {
                                let about = store_value(gap.clone());
                                // Beside the gap, and never part of it.
                                let hints = move || state.hints.with(|hints| {
                                    let (item, gap) = (id.get_value(), about.get_value());
                                    hints.iter()
                                        .filter(|hint| {
                                            hint.item_id == item
                                                && hint.code == gap.code
                                                && hint.subject == gap.subject
                                        })
                                        .map(|hint| view! {
                                            <span class="paper-derivation-hint"
                                                data-testid="paper-derivation-hint"
                                                title=t(locale, "publication.derivation.hint.note")>
                                                <em>{t(locale, "graph.origin.inferred")}</em>
                                                {hint_text(locale, hint)}
                                            </span>
                                        })
                                        .collect_view()
                                });
                                view! {
                                    <li data-gap=gap.code.clone()>
                                        {tf(
                                            locale,
                                            &format!("publication.derivation.gap.{}", gap.code),
                                            &[("subject", &gap.subject)],
                                        )}
                                        {hints}
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                    </div>
                })}
                {(!open.is_empty()).then(|| view! {
                    <div>
                        <h5>{t(locale, "publication.derivation.open")}</h5>
                        <ul data-testid="paper-derivation-open">
                            {open.into_iter().map(|gap| {
                                let point = PaperDerivationPoint::OpenPoint { subject: gap.subject.clone() };
                                view! {
                                    <li>
                                        {gap.subject}
                                        {confirm_view(locale, state, id, point, gap.confirmed_at, draft)}
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                    </div>
                })}
                {derivation.environments.map(|changes| environments_view(locale, changes))}
                {(!derivation.steps.is_empty()).then(|| view! {
                    <div>
                        <h5>{t(locale, "publication.derivation.steps")}</h5>
                        <ol data-testid="paper-derivation-steps">
                            {derivation.steps.into_iter().map(|step| view! {
                                <li data-proof=step.proof.clone() data-memory=step.memory.to_string()>
                                    <code>{step.produces}</code>
                                    {step.memory.then(|| view! {
                                        <span class="paper-derivation-memory">{t(locale, "publication.derivation.in_memory")}</span>
                                    })}
                                    <span class=format!("paper-derivation-proof is-{}", step.proof)>
                                        {[
                                            Some(t(locale, &format!("publication.derivation.proof.{}", step.proof))),
                                            step.made_by,
                                        ].into_iter().flatten().collect::<Vec<_>>().join(" · ")}
                                    </span>
                                    {(!step.does.is_empty()).then(|| view! { <span>{step.does}</span> })}
                                    {(!step.reads.is_empty()).then(|| view! {
                                        <span>{tf(locale, "publication.derivation.reads", &[("files", &step.reads.join(", "))])}</span>
                                    })}
                                    {(!step.takes.is_empty()).then(|| view! {
                                        <span>{tf(locale, "publication.derivation.takes", &[("names", &step.takes.join(", "))])}</span>
                                    })}
                                </li>
                            }).collect_view()}
                        </ol>
                    </div>
                })}
                {(!derivation.premises.is_empty()).then(|| view! {
                    <div>
                        <h5>{t(locale, "publication.derivation.premises")}</h5>
                        <ul data-testid="paper-derivation-premises">
                            {derivation.premises.into_iter().map(|premise| {
                                let point = PaperDerivationPoint::Premise {
                                    path: premise.path.clone(),
                                    kind: premise.kind.clone(),
                                    sha256: premise.sha256.clone(),
                                };
                                view! {
                                    <li>
                                        <code>{premise.path}</code>
                                        <span>{[
                                            Some(t(locale, &format!("publication.derivation.premise.{}", premise.kind))),
                                            Some(premise.what).filter(|what| !what.is_empty()),
                                        ].into_iter().flatten().collect::<Vec<_>>().join(" · ")}</span>
                                        {confirm_view(locale, state, id, point, premise.confirmed_at, draft)}
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                    </div>
                })}
            </div>
        </details>
    }
    .into_view()
}

/// The project's results that are in no figure or table of the paper yet.
#[component]
fn Pool(
    locale: ReadSignal<Locale>,
    state: BoardState,
    targets: Vec<(String, String)>,
) -> impl IntoView {
    let targets = store_value(targets);
    view! {
        <section class="paper-pool" data-testid="paper-pool">
            <div class="paper-pool-head">
                <div>
                    <h3>{t(locale.get(), "publication.pool.title")}</h3>
                    <p class="publication-help">{t(locale.get(), "publication.pool.hint")}</p>
                </div>
                <input type="search" class="paper-pool-search"
                    hidden=move || state.offered.with(|offered| offered.as_ref().is_none_or(|offered| offered.results.len() < 6))
                    placeholder=t(locale.get(), "publication.pool.search")
                    aria-label=t(locale.get(), "publication.pool.search")
                    prop:value=move || state.query.get()
                    on:input=move |event| state.query.set(event_target_value(&event)) />
            </div>
            {move || {
                let Some(offered) = state.offered.get() else {
                    return view! { <p class="publication-help">{t(locale.get(), "publication.pool.loading")}</p> }.into_view();
                };
                if offered.results.is_empty() {
                    return view! {
                        <p class="paper-pool-empty" data-testid="paper-pool-empty">{t(locale.get(), "publication.pool.empty")}</p>
                    }.into_view();
                }
                let query = state.query.get().trim().to_lowercase();
                let shown: Vec<PaperResultInfo> = offered.results.into_iter()
                    .filter(|result| query.is_empty()
                        || result.name.to_lowercase().contains(&query)
                        || result.paths.iter().any(|path| path.to_lowercase().contains(&query))
                        || [&result.session_title, &result.run_title].into_iter().flatten()
                            .any(|title| title.to_lowercase().contains(&query)))
                    .collect();
                if shown.is_empty() {
                    return view! { <p class="paper-pool-empty">{t(locale.get(), "publication.pool.no_match")}</p> }.into_view();
                }
                let album = store_value(images(shown.iter().filter_map(offered_preview)));
                view! {
                    <ul class="paper-pool-list">
                        {shown.into_iter().map(|result| pool_row(locale.get(), state, result, album, targets)).collect_view()}
                    </ul>
                    {(offered.more > 0).then(|| view! {
                        <p class="publication-help">{tf(locale.get(), "publication.pool.more", &[("n", &offered.more.to_string())])}</p>
                    })}
                }.into_view()
            }}
        </section>
    }
}

/// Where a result nobody used yet is read from.
fn offered_path(result: &PaperResultInfo) -> Option<String> {
    result.paths.first().cloned().or_else(|| {
        result
            .artifact_id
            .as_ref()
            .map(|id| format!("artifact:{id}"))
    })
}

fn offered_preview(result: &PaperResultInfo) -> Option<ModalArtifact> {
    previewed(offered_path(result)?, &result.name)
}

fn pool_row(
    locale: Locale,
    state: BoardState,
    result: PaperResultInfo,
    album: StoredValue<Vec<ModalArtifact>>,
    targets: StoredValue<Vec<(String, String)>>,
) -> View {
    // "" starts a new figure or table, "supplement" a supplementary one, and
    // anything else is the item to add the file to.
    let target = create_rw_signal(String::new());
    let table = result.kind == "table";
    let thumbnail = offered_path(&result);
    let shown = offered_preview(&result);
    let other_formats = result
        .paths
        .iter()
        .skip(1)
        .map(|path| extension(path))
        .collect::<Vec<_>>()
        .join(", ");
    let made = [
        result.run_title.clone().or(result.session_title.clone()),
        Some(format_relative_time(result.made_at, locale)).filter(|age| !age.is_empty()),
        Some(format_bytes(result.size_bytes)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let place_label = tf(
        locale,
        "publication.pool.place_named",
        &[("name", &result.name)],
    );
    let target_label = tf(locale, "publication.pool.target", &[("name", &result.name)]);
    let name = result.name.clone();
    let ask = match (result.paths.first(), &result.artifact_id) {
        (Some(path), _) => Some(ComposerReferenceChip::FilePath { path: path.clone() }),
        (None, Some(id)) => Some(ComposerReferenceChip::Artifact {
            id: id.clone(),
            name: name.clone(),
        }),
        (None, None) => None,
    }
    .map(|chip| ask_button(locale, &name, chip));
    let hover = result
        .paths
        .first()
        .cloned()
        .unwrap_or_else(|| name.clone());
    let place = move |_| {
        let wanted = target.get_untracked();
        let (item, kind) = match wanted.as_str() {
            "" => (None, None),
            "supplement" => (None, Some("supplement")),
            item => (Some(item.to_owned()), None),
        };
        state.invoke(
            "place_paper_result",
            serde_json::json!({ "input": {
                "revisionId": state.revision_id.get_untracked(),
                "paths": result.paths.clone(),
                "artifactId": result.artifact_id.clone(),
                "itemId": item,
                "kind": kind,
                "title": null,
            }}),
        );
    };
    view! {
        <li class="paper-pool-row" data-testid="paper-pool-row" data-name=name.clone()>
            {
                let face = view! { <Thumbnail path=thumbnail name=name.clone() table=table /> };
                match shown {
                    Some(file) => {
                        let label = tf(locale, "publication.preview.open", &[("name", &name)]);
                        view! {
                            <button type="button" class="paper-pool-face" data-testid="paper-pool-face"
                                title=label.clone() aria-label=label
                                on:click=move |_| state.on_preview.call((file.clone(), album.get_value()))>
                                {face}
                            </button>
                        }.into_view()
                    }
                    None => face.into_view(),
                }
            }
            <div class="paper-pool-text">
                <strong title=hover>{name}</strong>
                <span>
                    {made}
                    {(!other_formats.is_empty()).then(|| format!(" · {}", tf(
                        locale, "publication.pool.also", &[("formats", &other_formats)],
                    )))}
                </span>
            </div>
            <select aria-label=target_label on:change=move |event| target.set(event_target_value(&event))>
                <option value="" selected>{t(locale, if table { "publication.pool.new_table" } else { "publication.pool.new_figure" })}</option>
                <option value="supplement">{t(locale, "publication.pool.new_supplement")}</option>
                {targets.get_value().into_iter().map(|(id, title)| view! {
                    <option value=id>{tf(locale, "publication.pool.add_to", &[("item", &title)])}</option>
                }).collect_view()}
            </select>
            <button type="button" class="secondary" aria-label=place_label
                disabled=move || state.busy.get() on:click=place>
                {compose_icon("plus")}{t(locale, "publication.pool.place")}
            </button>
            {ask}
        </li>
    }
    .into_view()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(value: serde_json::Value) -> PublicationWorkspaceInfo {
        serde_json::from_value(value).unwrap()
    }

    fn item(id: &str, kind: &str, title: &str, ordinal: i64) -> serde_json::Value {
        serde_json::json!({
            "id": id, "revision_id": "r", "parent_item_id": null, "kind": kind,
            "title": title, "content": "", "ordinal": ordinal,
        })
    }

    fn binding(id: &str, item: &str, selection: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "revision_id": "r", "item_id": item, "source_kind": "artifact_version",
            "source_id": format!("version-{id}"), "purpose": "", "supported_claim_item_id": null,
            "selection_state": selection, "review_state": "unreviewed",
            "reproduction_state": "not_run", "visibility": "private", "source_snapshot_json": "{}",
        })
    }

    fn lineage(
        binding: &str,
        name: &str,
        quality: &str,
        execution: Option<&str>,
    ) -> serde_json::Value {
        serde_json::json!({
            "binding_id": binding, "source_label": name, "quality": quality,
            "exact_version_id": null, "version_number": 1, "checksum": null,
            "capture_timing": null, "producing_run_id": null, "producing_execution_id": execution,
            "run_input_count": 1, "run_output_count": 1, "code_snapshot_count": 1,
            "environment_captured": true,
        })
    }

    #[test]
    fn a_card_says_what_its_figure_still_needs() {
        let current = workspace(serde_json::json!({
            "publication": null, "revision": null, "readiness": null,
            "effective_capability_level": null,
            "items": [
                item("intro", "section", "Intro", 0), item("f1", "figure", "Figure 1", 1),
                item("f2", "figure", "Figure 2", 2), item("f3", "figure", "Figure 3", 3),
                item("f4", "figure", "Figure 4", 4), item("t1", "table", "Table 1", 5),
                item("f5", "figure", "Figure 5", 6), item("f6", "figure", "Figure 6", 7),
            ],
            "bindings": [
                binding("a", "f1", "selected"), binding("b", "f2", "selected"),
                binding("c", "f3", "selected"), binding("d", "f4", "rejected"),
                binding("e", "t1", "selected"), binding("f", "f5", "selected"),
                binding("f2", "f5", "selected"), binding("g", "f6", "selected"),
            ],
            "lineage": [
                lineage("a", "one.png", "exact", Some("e1")),
                lineage("b", "two.png", "exact", Some("e2")),
                lineage("c", "three.png", "uncertain", None),
                lineage("d", "four.png", "exact", Some("e4")),
                lineage("e", "table.csv", "likely", Some("e5")),
                lineage("f", "five.png", "exact", Some("e6")),
                lineage("f2", "five.pdf", "exact", Some("e6")),
                lineage("g", "six.png", "exact", Some("e7")),
            ],
            "evidence_files": [
                { "binding_id": "a", "path": "one.png", "state": "current" },
                { "binding_id": "b", "path": "two.png", "state": "changed" },
                { "binding_id": "f", "path": "five.png", "state": "current",
                  "changed_inputs": ["data/counts.csv", "plot.R"] },
                { "binding_id": "f2", "path": "five.pdf", "state": "current",
                  "changed_inputs": ["data/counts.csv"] },
                // What it was made from still tells when the file itself is gone.
                { "binding_id": "g", "path": "six.png", "state": "missing",
                  "changed_inputs": ["data/counts.csv"] },
            ],
        }));
        let cards = cards(&current);
        let standings: Vec<(&str, Standing)> = cards
            .iter()
            .map(|card| (card.item.id.as_str(), card.standing))
            .collect();
        // Sections stay off the board, and a rejected file does not count.
        assert_eq!(
            standings,
            [
                ("f1", Standing::Exact),
                ("f2", Standing::Changed),
                ("f3", Standing::Unrecorded),
                ("f4", Standing::Empty),
                ("t1", Standing::Likely),
                ("f5", Standing::Outdated),
                ("f6", Standing::Outdated),
            ]
        );
        assert_eq!(cards[1].changed, ["b"]);
        assert_eq!(cards[5].changed_inputs, ["data/counts.csv", "plot.R"]);
        assert_eq!(
            input_names(Locale::En, &cards[5].changed_inputs),
            "counts.csv +1 more"
        );
        assert_eq!(
            input_names(Locale::En, &cards[6].changed_inputs),
            "counts.csv"
        );
        assert!(cards[0].first && !cards[0].last);
        assert!(!cards[6].first && cards[6].last);
        // The only table neither moves up nor down.
        assert!(cards[4].first && cards[4].last);
    }

    #[test]
    fn a_card_carries_the_derivation_checked_for_its_figure() {
        let current = workspace(serde_json::json!({
            "publication": null, "revision": null, "readiness": null,
            "effective_capability_level": null,
            "items": [item("f1", "figure", "Figure 1", 0), item("f2", "figure", "Figure 2", 1)],
            "bindings": [binding("a", "f1", "selected"), binding("b", "f2", "selected")],
            "lineage": [
                lineage("a", "one.png", "exact", Some("e1")),
                lineage("b", "two.png", "exact", Some("e2")),
            ],
            "derivations": [{
                "item_id": "f1", "level": "last_step", "stale": true, "checked_at": 5,
                "steps": [{
                    "produces": "figures/one.png", "proof": "verified",
                    "made_by": "Survival · python #3", "does": "Plots survival",
                    "reads": ["results/fit.csv"],
                }],
                "premises": [{ "path": "data/raw.csv", "kind": "data", "what": "From the clinic" }],
                "gaps": [
                    { "code": "input_unexplained", "subject": "results/fit.csv", "by": "checker" },
                    { "code": "open_point", "subject": "n per group?", "by": "assistant" },
                    { "code": "environment_missing", "subject": "figures/one.png", "by": "checker" },
                ],
                // What the host keeps for itself is not the page's concern.
                "said": [], "targets": [], "schema": 1,
            }],
        }));
        let cards = cards(&current);
        let derivation = cards[0].derivation.as_ref().unwrap();
        assert_eq!(derivation.level, "last_step");
        assert!(derivation.stale);
        assert_eq!(
            derivation.steps[0].made_by.as_deref(),
            Some("Survival · python #3")
        );
        // What the records lack is counted apart from the assistant's doubts.
        let (missing, open) = gaps_by_source(derivation);
        let codes: Vec<&str> = missing.iter().map(|gap| gap.code.as_str()).collect();
        assert_eq!(codes, ["input_unexplained", "environment_missing"]);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].subject, "n per group?");
        // A figure nobody derived has none, whatever its source says.
        assert!(cards[1].derivation.is_none());
        assert_eq!(cards[1].standing, Standing::Exact);
    }

    #[test]
    fn an_environment_difference_reads_by_what_it_is_about() {
        let current = workspace(serde_json::json!({
            "publication": null, "revision": null, "readiness": null,
            "effective_capability_level": null,
            "items": [item("f1", "figure", "Figure 1", 0)],
            "bindings": [binding("a", "f1", "selected")],
            "derivations": [{
                "item_id": "f1", "level": "closed",
                "environments": {
                    "environments": [
                        { "language": "r", "version": "4.3.2", "steps": ["figures/one.png"] },
                        { "language": "r", "version": "4.4.1", "platform": "aarch64-apple-darwin20",
                          "steps": ["results/de.csv"], "more_steps": 3 },
                    ],
                    "differences": [
                        { "language": "r", "part": "interpreter", "values": ["4.3.2", "4.4.1"] },
                        { "language": "r", "part": "platform", "values": ["", "aarch64-apple-darwin20"] },
                        { "language": "r", "part": "package", "name": "Seurat", "values": ["5.0.1", "5.1.0"] },
                        { "language": "julia", "part": "package", "name": "Plots", "values": ["1", "", "2"] },
                    ],
                },
            }],
        }));
        let cards = cards(&current);
        let changes = cards[0]
            .derivation
            .as_ref()
            .unwrap()
            .environments
            .as_ref()
            .unwrap();
        assert_eq!(changes.more, 0);
        assert_eq!(changes.environments[0].more_steps, 0);
        assert_eq!(changes.environments[1].more_steps, 3);
        let told: Vec<(String, String)> = changes
            .differences
            .iter()
            .map(|difference| difference_text(Locale::En, difference))
            .collect();
        let told: Vec<(&str, &str)> = told
            .iter()
            .map(|(subject, values)| (subject.as_str(), values.as_str()))
            .collect();
        assert_eq!(
            told,
            [
                ("R", "4.3.2 / 4.4.1"),
                ("R platform", "\u{2014} / aarch64-apple-darwin20"),
                ("R Seurat", "5.0.1 / 5.1.0"),
                ("julia Plots", "1 / \u{2014} / 2"),
            ]
        );
        assert_eq!(
            difference_text(Locale::Zh, &changes.differences[1]).0,
            "R 平台"
        );
        // A derivation checked before this was kept says nothing.
        let earlier: PaperDerivationInfo =
            serde_json::from_value(serde_json::json!({ "item_id": "f1", "level": "closed" }))
                .unwrap();
        assert_eq!(earlier.environments, None);
    }

    #[test]
    fn hints_are_asked_for_the_gaps_scripts_can_speak_about() {
        let current = workspace(serde_json::json!({
            "publication": null, "revision": null, "readiness": null,
            "effective_capability_level": null,
            "items": [item("f1", "figure", "Figure 1", 0)],
            "bindings": [binding("a", "f1", "selected")],
            "derivations": [{
                "item_id": "f1", "level": "last_step",
                "gaps": [
                    { "code": "input_unexplained", "subject": "results/fit.csv", "by": "checker" },
                    { "code": "script_inputs_unknown", "subject": "plot.R", "by": "checker" },
                    // The records have nothing more to say here, and what the
                    // assistant raised is its own.
                    { "code": "environment_missing", "subject": "figures/a.png", "by": "checker" },
                    { "code": "open_point", "subject": "n per group?", "by": "assistant" },
                ],
            }],
        }));
        let about =
            |code: &str, subject: &str| ("f1".to_owned(), code.to_owned(), subject.to_owned());
        assert_eq!(
            hinted_gaps(&current),
            [
                about("input_unexplained", "results/fit.csv"),
                about("script_inputs_unknown", "plot.R")
            ]
        );

        let hint = |kind: &str, files: &[&str]| PaperDerivationHintInfo {
            item_id: "f1".into(),
            code: "input_unexplained".into(),
            subject: "results/fit.csv".into(),
            kind: kind.into(),
            script: "scripts/fit.py".into(),
            line: 12,
            files: files.iter().map(|file| (*file).to_owned()).collect(),
        };
        assert_eq!(
            hint_text(Locale::En, &hint("written_by", &[])),
            "scripts/fit.py writes it at line 12"
        );
        assert_eq!(
            hint_text(
                Locale::En,
                &hint("written_by", &["data/a.csv", "data/b.csv"])
            ),
            "scripts/fit.py writes it at line 12, after reading data/a.csv, data/b.csv"
        );
        assert_eq!(
            hint_text(Locale::Zh, &hint("script_reads", &["data/a.csv"])),
            "scripts/fit.py 读取 data/a.csv"
        );
    }

    #[test]
    fn a_draft_has_its_unchecked_figures_checked_and_a_finalized_version_none() {
        let paper = |state: &str| {
            workspace(serde_json::json!({
                "publication": null, "readiness": null, "effective_capability_level": null,
                "revision": {
                    "id": "r", "publication_id": "p", "parent_revision_id": null,
                    "revision_number": 1, "label": "Submission", "state": state,
                    "capability_level": "traceable", "manifest_sha256": null,
                    "frozen_at": null, "published_at": null,
                },
                "items": [
                    item("f1", "figure", "Figure 1", 0), item("f2", "figure", "Figure 2", 1),
                    item("f3", "figure", "Figure 3", 2), item("f4", "figure", "Figure 4", 3),
                    item("t1", "table", "Table 1", 4), item("s1", "section", "Results", 5),
                ],
                "bindings": [
                    binding("a", "f1", "selected"), binding("b", "f2", "selected"),
                    // One figure in two formats, and a file that was taken out.
                    binding("c2", "f3", "selected"), binding("c1", "f3", "selected"),
                    binding("c0", "f3", "rejected"),
                    binding("e", "s1", "selected"),
                ],
                "derivations": [
                    { "item_id": "f1", "level": "closed", "stale": false },
                    { "item_id": "f2", "level": "closed", "stale": true },
                ],
            }))
        };
        // Checked for its files, without a file, and no figure or table:
        // these are left alone.
        assert_eq!(
            unchecked(&paper("draft")),
            [
                ("f2".to_owned(), vec!["version-b".to_owned()]),
                (
                    "f3".to_owned(),
                    vec!["version-c1".to_owned(), "version-c2".to_owned()]
                ),
            ]
        );
        assert!(unchecked(&paper("frozen")).is_empty());
    }

    #[test]
    fn every_level_proof_and_gap_the_host_gives_has_wording_in_both_locales() {
        // `Level`, `Proof`, `PremiseKind` and `GapCode` of the host's
        // `paper_derivation`. An open point is shown in the assistant's words.
        let keys = [
            "unchecked",
            "level.none",
            "level.stated",
            "level.last_step",
            "level.closed",
            "level_hint.none",
            "level_hint.stated",
            "level_hint.last_step",
            "level_hint.closed",
            "proof.verified",
            "proof.recorded",
            "proof.asserted",
            "proof.session",
            "premise.data",
            "premise.code",
            "premise.external",
            "premise.no_input",
            "confirm",
            "unconfirm",
            "confirmed",
            "unconfirmed",
            "confirmed_count",
            "confirmed_count_hint",
            "confirm_hint.premise",
            "confirm_hint.open",
            "gap.no_file",
            "gap.step_missing",
            "gap.changed_after_code",
            "gap.step_asserted",
            "gap.content_not_kept",
            "gap.input_unexplained",
            "gap.inputs_unrecorded",
            "gap.memory_unrecorded",
            "hint.written_by",
            "hint.written_by_from",
            "hint.script_reads",
            "hint.note",
            "relationships",
            "relationships_hint",
            "gap.script_inputs_unknown",
            "gap.read_unconfirmed",
            "gap.code_missing",
            "gap.environment_missing",
            "gap.premise_changed",
            "gap.premise_missing",
            "gap.trace_cut",
        ];
        for locale in [Locale::En, Locale::Zh] {
            for key in keys {
                let key = format!("publication.derivation.{key}");
                assert_ne!(t(locale, &key), key);
            }
        }
    }

    #[test]
    fn the_file_that_can_be_shown_stands_for_a_figure() {
        let current = workspace(serde_json::json!({
            "publication": null, "revision": null, "readiness": null,
            "effective_capability_level": null,
            "items": [item("f1", "figure", "Figure 1", 0)],
            "bindings": [binding("pdf", "f1", "selected"), binding("png", "f1", "selected")],
            "lineage": [
                lineage("pdf", "one.pdf", "exact", Some("e")),
                lineage("png", "one.png", "exact", Some("e")),
            ],
        }));
        let cards = cards(&current);
        assert_eq!(cards[0].names, ["one.png", "one.pdf"]);
        // Both open large, at the content the paper keeps.
        assert_eq!(
            cards[0].shown,
            [
                (
                    "artifact-version:version-png".to_owned(),
                    "one.png".to_owned(),
                    "image".to_owned()
                ),
                (
                    "artifact-version:version-pdf".to_owned(),
                    "one.pdf".to_owned(),
                    "pdf".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn files_open_the_way_their_type_is_shown() {
        let kind = |name: &str| previewed("p".into(), name).map(|(_, _, kind)| kind);
        assert_eq!(kind("a.TIFF").as_deref(), Some("image"));
        assert_eq!(kind("a.svg").as_deref(), Some("image"));
        assert_eq!(kind("a.pdf").as_deref(), Some("pdf"));
        assert_eq!(kind("a.tsv").as_deref(), Some("csv"));
        assert_eq!(kind("a.xlsx").as_deref(), Some("xlsx"));
        assert_eq!(kind("a.eps"), None);
        let album = images(
            ["a.png", "b.csv", "c.tif"]
                .iter()
                .filter_map(|name| previewed((*name).into(), name)),
        );
        assert_eq!(album.len(), 2);
    }

    #[test]
    fn a_card_shows_the_start_of_its_table() {
        let wide = "gene\tlfc\tp\tq\tnote\n".to_owned() + &"A\t1\t2\t3\tx\n".repeat(40);
        let rows = glimpse(&wide).unwrap();
        assert_eq!(rows[0], ["gene", "lfc", "p", "q"]);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[6], ["A", "1", "2", "3"]);
        assert_eq!(glimpse("\n"), None);
    }
}
