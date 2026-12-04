//! Import local Codex and Claude histories or a reviewed Wisp conversation archive.
use std::collections::HashMap;

use crate::i18n::{fill, tr};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_dto::native_session_import::{ArchivePreview, ImportRequest, ImportResult};
use wisp_server::desktop::{ExternalConversation, ImportOutcome};

use super::{
    Workspace,
    shell::error_banner,
    surfaces::{self, DialogWidth},
};
use crate::{backend::receive, layers::Layer, present::Tone};

/// The import dialog's state.
#[derive(Default)]
pub(super) struct Imports {
    generation: uuid::Uuid,
    archive: Option<ArchivePreview>,
    receipt: Option<ImportResult>,
    /// What was found; `None` while looking.
    pub found: Option<Vec<ExternalConversation>>,
    pub error: Option<String>,
    /// The file being imported now.
    pub busy: Option<String>,
    /// What was done this time, by file: the conversation and how.
    pub done: HashMap<String, (String, ImportOutcome)>,
}

impl Workspace {
    fn imports_open(&self, project: &str, generation: uuid::Uuid) -> bool {
        self.imports.generation == generation
            && self.layers.contains(Layer::ImportConversations)
            && self.state.project.as_deref() == Some(project)
    }

    pub(super) fn open_imports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.layers.close(Layer::Palette);
        self.layers.open(Layer::ImportConversations);
        let generation = uuid::Uuid::new_v4();
        self.imports = Imports {
            generation,
            ..Default::default()
        };
        let reply = self.backend.external_conversations(project.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if !this.imports_open(&project, generation) {
                    return;
                }
                match result {
                    Ok(found) => this.imports.found = Some(found),
                    Err(error) => {
                        this.imports.found = Some(Vec::new());
                        this.imports.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn import_one(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        if self.imports.busy.is_some() {
            return;
        }
        self.imports.busy = Some(path.clone());
        self.imports.error = None;
        let generation = self.imports.generation;
        let reply = self
            .backend
            .import_external_conversation(project.clone(), path.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.imports_open(&project, generation) {
                    return;
                }
                this.imports.busy = None;
                match result {
                    Ok(done) => {
                        this.imports.done.insert(path, done);
                        this.refresh_lists(window, cx);
                    }
                    Err(error) => this.imports.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_session_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        if self.imports.busy.is_some() {
            return;
        }
        let generation = self.imports.generation;
        self.imports.busy = Some(String::new());
        self.imports.error = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Choose Wisp session archive").into()),
        });
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => receive(backend.preview_session_archive(project.clone(), path))
                        .await
                        .map(Some),
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                if !this.imports_open(&project, generation) {
                    return;
                }
                this.imports.busy = None;
                match result {
                    Ok(Some(preview)) => {
                        this.imports.archive = Some(preview);
                        this.imports.receipt = None;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        this.imports.archive = None;
                        this.imports.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn import_reviewed_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = &self.imports.archive else {
            return;
        };
        let project = review.project_id.clone();
        let generation = self.imports.generation;
        if !self.imports_open(&project, generation) || self.imports.busy.is_some() {
            return;
        }
        let request = ImportRequest {
            archive_path: review.archive_path.clone(),
            sha256: review.sha256.clone(),
            source_session_id: review.source_session_id.clone(),
        };
        self.imports.busy = Some(request.archive_path.clone());
        self.imports.error = None;
        let reply = self
            .backend
            .import_session_archive(project.clone(), request);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if result.is_ok() && this.state.project.as_deref() == Some(&project) {
                    this.refresh_lists(window, cx);
                }
                if !this.imports_open(&project, generation) {
                    return;
                }
                this.imports.busy = None;
                match result {
                    Ok(done) => {
                        this.imports.receipt = Some(done);
                        this.imports.archive = None;
                    }
                    Err(error) => this.imports.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_imports(&mut self, cx: &mut Context<Self>) {
        if self.layers.close(Layer::ImportConversations) {
            self.imports = Imports::default();
            cx.notify();
        }
    }

    pub(super) fn render_imports(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let now = chrono::Utc::now().timestamp();
        let mut card = surfaces::dialog("imports", DialogWidth::Wide, tr("Import conversations"))
            .close_on_click_outside(cx.listener(|this, _, _, cx| this.close_imports(cx)))
            .child(
                Button::new("choose-session-archive")
                    .label(tr("Choose Wisp session archive"))
                    .small()
                    .disabled(self.imports.busy.is_some())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.choose_session_archive(window, cx)),
                    ),
            );
        if let Some(preview) = &self.imports.archive {
            card = card
                .child(div().text_sm().child(preview.title.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(preview.archive_path.clone()),
                )
                .child(div().text_sm().child(fill(
                    tr("{} messages · {} archived files"),
                    &[&preview.message_count, &preview.artifacts.len()],
                )));
            for path in preview.artifacts.iter().take(4) {
                card = card.child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .child(path.clone()),
                );
            }
            card = card.child(
                Button::new("import-reviewed-archive")
                    .label(tr("Import this archive"))
                    .small()
                    .primary()
                    .disabled(self.imports.busy.is_some())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.import_reviewed_archive(window, cx)),
                    ),
            );
        }
        if let Some(result) = &self.imports.receipt {
            let project = result.project_id.clone();
            let frame = result.frame_id.clone();
            let status = match result.status.as_str() {
                "imported" => ImportOutcome::Imported,
                "updated" => ImportOutcome::Updated,
                _ => ImportOutcome::Unchanged,
            };
            card = card.child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(crate::present::import_outcome(status))
                    .child(
                        Button::new("open-session-archive")
                            .label(tr("Open it"))
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_imports(cx);
                                this.open_session(project.clone(), frame.clone(), window, cx);
                            })),
                    ),
            );
            if !result.missing_artifacts.is_empty() {
                card = card.child(div().text_sm().child(fill(
                    tr("{} files could not be restored"),
                    &[&result.missing_artifacts.len()],
                )));
                for path in result.missing_artifacts.iter().take(4) {
                    card = card.child(div().truncate().text_xs().child(path.clone()));
                }
            }
        }
        card = card.child(div().text_sm().text_color(muted).child(tr(
                "Conversations kept on this computer under ~/.codex/sessions and ~/.claude/projects. One goes into this project in a group named after the tool; importing it again brings in only what was added since.",
            )));
        if let Some(error) = &self.imports.error {
            card = card.child(error_banner(error, cx));
        }
        match &self.imports.found {
            None => {
                card = card.child(div().text_sm().text_color(muted).child(tr("Looking…")));
            }
            Some(found) if found.is_empty() => {
                card = card.child(div().text_sm().text_color(muted).child(tr(
                    "No Codex or Claude Code conversations were found on this computer.",
                )));
            }
            Some(found) => {
                for (index, external) in found.iter().enumerate() {
                    let path = external.path.clone();
                    let done = self.imports.done.get(&path);
                    let busy = self.imports.busy.as_deref() == Some(path.as_str());
                    let mut line = div()
                        .h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(muted)
                        .child(crate::home::age(now, external.modified_ms / 1000));
                    if !external.folder.is_empty() {
                        line = line.child(div().truncate().child(external.folder.clone()));
                    }
                    let action = match done {
                        Some((session, outcome)) => {
                            let session = session.clone();
                            let project = self.state.project.clone().unwrap_or_default();
                            Button::new(("import-open", index))
                                .label(crate::present::import_outcome(*outcome))
                                .xsmall()
                                .ghost()
                                .tooltip(tr("Open it"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_imports(cx);
                                    this.open_session(project.clone(), session.clone(), window, cx);
                                }))
                        }
                        None => Button::new(("import-one", index))
                            .label(if busy {
                                tr("Importing…")
                            } else if external.imported {
                                tr("Bring in what's new")
                            } else {
                                tr("Import")
                            })
                            .xsmall()
                            .disabled(self.imports.busy.is_some())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.import_one(path.clone(), window, cx)
                            })),
                    };
                    card = card.child(
                        div()
                            .h_flex()
                            .gap_3()
                            .py_2()
                            .border_b_1()
                            .border_color(border)
                            .child(super::surfaces::status(
                                external.source.to_string(),
                                Tone::Neutral,
                                cx,
                            ))
                            .child(
                                div()
                                    .v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().text_sm().child(external.title.clone()))
                                    .child(line),
                            )
                            .child(action),
                    );
                }
            }
        }
        card.action(
            Button::new("imports-close")
                .label(tr("Close"))
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.close_imports(cx))),
        )
    }
}
