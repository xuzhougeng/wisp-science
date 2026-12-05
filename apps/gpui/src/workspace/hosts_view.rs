//! The Environments tab of the side panel: this computer, saved SSH hosts
//! and registered WSL distributions, with the conversation's interpreters.
//! For SSH hosts, which of them the conversation's work may run on, and a
//! check, a terminal, its folders, the interpreters its last check found,
//! the conversation's Python and R there, the interpreter paths kept on it,
//! the project's runs there and the files the project placed there. A run
//! on a host that is not attached is refused, so attaching one is what
//! lets the model use it.
use crate::i18n::tr;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};

use super::{
    Workspace, chip,
    shell::{error_banner, glyph, icon_button},
    surfaces::{self, DialogWidth},
};
use crate::{
    backend::receive,
    layers::Layer,
    panel::PanelTab,
    present::Tone,
    settings::{self, Section},
};
use wisp_dto::native_runtimes::{ListedRuntime, RuntimeControl, RuntimeHandle};
use wisp_server::desktop::{
    HostInterpreters, HostRun, RuntimeLanguage, RuntimeRow, RuntimeState, StagedFile, StagedState,
};

pub(super) struct RuntimeInspection {
    handle: RuntimeHandle,
    objects: Option<Result<wisp_dto::RuntimeObjectList, String>>,
}

/// How many of a host's runs its card lists.
const HOST_RUNS_SHOWN: usize = 20;

/// What one host's card shows under its actions, as the WebView's Runs,
/// Remote files and Runtimes views of a server and its interpreter form:
/// nothing until it is read.
pub(super) enum HostDetail {
    Runs {
        alias: String,
        runs: Option<Result<Vec<HostRun>, String>>,
    },
    Placed {
        alias: String,
        files: Option<Result<Vec<StagedFile>, String>>,
        /// A file is being deleted.
        busy: bool,
    },
    /// The conversation's Python and R there.
    Runtimes {
        context: String,
        /// The language being started there.
        starting: Option<RuntimeLanguage>,
        available: Option<Result<wisp_dto::native_runtimes::InterpreterAvailability, String>>,
        inventory: Option<Result<Vec<ListedRuntime>, String>>,
        request_id: String,
        control_busy: Option<String>,
        inspected: Option<RuntimeInspection>,
    },
    /// The Python and Rscript paths kept on the host, in the form's fields.
    Interpreters {
        context: String,
        request_id: String,
        kept: Option<Result<HostInterpreters, String>>,
        /// They are being saved.
        busy: bool,
    },
}

fn interpreter_context(alias: &str) -> String {
    if alias.is_empty() {
        "local".into()
    } else {
        format!("ssh:{alias}")
    }
}

fn interpreter_available(
    available: &Option<Result<wisp_dto::native_runtimes::InterpreterAvailability, String>>,
    language: RuntimeLanguage,
) -> bool {
    available
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|available| match language {
            RuntimeLanguage::Python => available.python,
            RuntimeLanguage::R => available.r,
        })
}

fn runtime_owner_title(row: &ListedRuntime) -> String {
    let project = if row.project_name.trim().is_empty() {
        &row.handle.project_id
    } else {
        &row.project_name
    };
    let session = if row.session_title.trim().is_empty() {
        &row.handle.session_id
    } else {
        &row.session_title
    };
    format!("{project} · {session}")
}

fn listed_runtime_actions(state: RuntimeState) -> (bool, bool, Option<RuntimeControl>) {
    (
        matches!(state, RuntimeState::Ready | RuntimeState::Busy),
        !matches!(state, RuntimeState::Starting | RuntimeState::Stopping),
        match state {
            RuntimeState::Stopping => None,
            RuntimeState::Stopped => Some(RuntimeControl::Dismiss),
            _ => Some(RuntimeControl::Stop),
        },
    )
}

/// Which of those a host's button opens.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailKind {
    Runs,
    Placed,
    Runtimes,
    Interpreters,
}

impl HostDetail {
    fn context_id(&self) -> String {
        match self {
            Self::Runs { alias, .. } | Self::Placed { alias, .. } => format!("ssh:{alias}"),
            Self::Runtimes { context, .. } | Self::Interpreters { context, .. } => context.clone(),
        }
    }

    fn accepts_interpreters(&self, context: &str, request: &str) -> bool {
        matches!(self, Self::Interpreters { context: shown, request_id, .. } if shown == context && request_id == request)
    }

    fn kind(&self) -> DetailKind {
        match self {
            Self::Runs { .. } => DetailKind::Runs,
            Self::Placed { .. } => DetailKind::Placed,
            Self::Runtimes { .. } => DetailKind::Runtimes,
            Self::Interpreters { .. } => DetailKind::Interpreters,
        }
    }
}

/// The conversation's interpreter of `language` on `context`, the latest
/// one when a stopped one is still listed.
fn runtime_on<'a>(
    rows: &'a [RuntimeRow],
    context: &str,
    language: RuntimeLanguage,
) -> Option<&'a RuntimeRow> {
    rows.iter()
        .rev()
        .find(|row| row.context == context && row.language == language)
}

impl Workspace {
    /// Shows a host's runs, the files the project placed there, the
    /// conversation's interpreters there or the paths kept for them, under
    /// its card; the same again closes it.
    fn toggle_host_detail(
        &mut self,
        alias: String,
        kind: DetailKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_context_detail(interpreter_context(&alias), kind, window, cx);
    }

    fn toggle_context_detail(
        &mut self,
        context: String,
        kind: DetailKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Storage and host-run actions are SSH-only; runtime forms use the
        // canonical context ID so WSL names never become SSH aliases.
        if matches!(kind, DetailKind::Runs | DetailKind::Placed) && !context.starts_with("ssh:") {
            return;
        }
        let alias = context.strip_prefix("ssh:").unwrap_or_default().to_owned();
        let open = self
            .host_detail
            .as_ref()
            .is_some_and(|detail| detail.context_id() == context && detail.kind() == kind);
        self.host_detail = None;
        self.staged_removing = None;
        self.layers.close(Layer::HostDetail);
        if open {
            cx.notify();
            return;
        }
        let Some(project) = self.state.project.clone() else {
            return;
        };
        // One thing under a card at a time.
        self.storage_host = None;
        self.layers.close(Layer::HostStorageForm);
        let request_id = uuid::Uuid::new_v4().to_string();
        self.host_detail = Some(match kind {
            DetailKind::Runs => HostDetail::Runs {
                alias: alias.clone(),
                runs: None,
            },
            DetailKind::Placed => HostDetail::Placed {
                alias: alias.clone(),
                files: None,
                busy: false,
            },
            DetailKind::Runtimes => HostDetail::Runtimes {
                context: context.clone(),
                starting: None,
                available: None,
                inventory: None,
                request_id: String::new(),
                control_busy: None,
                inspected: None,
            },
            DetailKind::Interpreters => HostDetail::Interpreters {
                context: context.clone(),
                request_id: request_id.clone(),
                kept: None,
                busy: false,
            },
        });
        self.layers.open(Layer::HostDetail);
        if kind == DetailKind::Interpreters {
            for field in &self.interpreter_fields {
                field.update(cx, |input, cx| input.set_value("", window, cx));
            }
            let reply = self.backend.runtime_interpreters(context.clone());
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.show_interpreters(&context, &request_id, result, window, cx);
                    cx.notify();
                });
            })
            .detach();
        } else if kind == DetailKind::Runtimes {
            self.reload_host_runtimes(window, cx);
        } else if kind == DetailKind::Runs {
            let reply = self.backend.host_runs(project, alias.clone());
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(HostDetail::Runs { alias: shown, runs }) = &mut this.host_detail
                        && *shown == alias
                    {
                        *runs = Some(result);
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            let reply = self.backend.host_staged_files(project, alias.clone());
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    this.show_placed(&alias, result);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn reload_host_runtimes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(HostDetail::Runtimes {
            context,
            available,
            inventory,
            request_id,
            inspected,
            ..
        }) = &mut self.host_detail
        else {
            return;
        };
        *available = None;
        *inventory = None;
        *inspected = None;
        *request_id = uuid::Uuid::new_v4().to_string();
        let request_id = request_id.clone();
        let context = context.clone();
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        let reply = self
            .backend
            .runtime_inventory(project, session, context.clone());
        self.load_status(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if !this.state.current(&selection) {
                    return;
                }
                if let Some(HostDetail::Runtimes {
                    context: shown,
                    available,
                    inventory,
                    request_id: current,
                    ..
                }) = &mut this.host_detail
                    && *shown == context
                    && *current == request_id
                {
                    match result {
                        Ok(result) => {
                            *available = Some(Ok(result.availability));
                            *inventory = Some(Ok(result.runtimes));
                        }
                        Err(error) => {
                            *available = Some(Err(error.clone()));
                            *inventory = Some(Err(error));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn inspect_other_runtime(
        &mut self,
        handle: RuntimeHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        let Some(HostDetail::Runtimes {
            request_id,
            inspected,
            ..
        }) = &mut self.host_detail
        else {
            return;
        };
        let request_id = request_id.clone();
        *inspected = Some(RuntimeInspection {
            handle: handle.clone(),
            objects: None,
        });
        let reply = self
            .backend
            .inspect_listed_runtime(project, session, handle.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if !this.state.current(&selection) {
                    return;
                }
                if let Some(HostDetail::Runtimes {
                    request_id: current,
                    inspected: Some(inspected),
                    ..
                }) = &mut this.host_detail
                    && *current == request_id
                    && inspected.handle == handle
                {
                    inspected.objects = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn control_other_runtime(
        &mut self,
        handle: RuntimeHandle,
        action: RuntimeControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        let Some(HostDetail::Runtimes {
            request_id,
            control_busy,
            ..
        }) = &mut self.host_detail
        else {
            return;
        };
        if control_busy.is_some() {
            return;
        }
        *control_busy = Some(handle.runtime_id.clone());
        let request_id = request_id.clone();
        let reply = self
            .backend
            .control_listed_runtime(project, session, handle, action);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.state.current(&selection) {
                    return;
                }
                let Some(HostDetail::Runtimes {
                    request_id: current,
                    control_busy,
                    ..
                }) = &mut this.host_detail
                else {
                    return;
                };
                if *current != request_id {
                    return;
                }
                *control_busy = None;
                if let Err(error) = result {
                    this.error = Some(error);
                }
                this.reload_host_runtimes(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Takes the files placed on `alias` that were read, when that host's
    /// list is still the one open.
    fn show_placed(&mut self, alias: &str, result: Result<Vec<StagedFile>, String>) {
        if let Some(HostDetail::Placed {
            alias: shown,
            files,
            busy,
        }) = &mut self.host_detail
            && shown == alias
        {
            *files = Some(result);
            *busy = false;
        }
    }

    /// Puts the paths kept on `context` in the form, with what its check
    /// found as the hint of a field left empty, when that environment's form is
    /// still the one open.
    fn show_interpreters(
        &mut self,
        context: &str,
        request_id: &str,
        result: Result<HostInterpreters, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .host_detail
            .as_ref()
            .is_some_and(|detail| detail.accepts_interpreters(context, request_id))
        {
            return;
        }
        let Some(HostDetail::Interpreters { kept, busy, .. }) = &mut self.host_detail else {
            return;
        };
        *busy = false;
        if let Ok(paths) = &result {
            for (field, (value, found)) in self.interpreter_fields.iter().zip([
                (&paths.python, &paths.found_python),
                (&paths.rscript, &paths.found_rscript),
            ]) {
                let hint = found
                    .clone()
                    .unwrap_or_else(|| tr("What its check finds").to_owned());
                field.update(cx, |input, cx| {
                    input.set_value(value.clone(), window, cx);
                    input.set_placeholder(hint, window, cx);
                });
            }
        }
        *kept = Some(result);
    }

    /// Keeps the paths in the form on the host, as the WebView's
    /// interpreter form saves them.
    fn save_interpreters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(HostDetail::Interpreters {
            context,
            request_id,
            busy,
            ..
        }) = &mut self.host_detail
        else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        let context = context.clone();
        let request_id = request_id.clone();
        let [python, rscript] =
            [0, 1].map(|at| self.interpreter_fields[at].read(cx).value().to_string());
        self.error = None;
        let reply = self
            .backend
            .set_runtime_interpreters(context.clone(), python, rscript);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.host_detail.as_ref().is_some_and(|detail| detail.accepts_interpreters(&context, &request_id)) { return; }
                match result {
                    Ok(paths) => {
                        this.show_interpreters(&context, &request_id, Ok(paths), window, cx);
                        this.notice = Some(crate::i18n::fill(
                            tr("The interpreters for {} are saved. One already running keeps its own until it is restarted."),
                            &[&if context == "local" { tr("This computer").to_owned() } else { context.clone() }],
                        ));
                    }
                    // The form stays open with what was typed.
                    Err(error) => {
                        if let Some(HostDetail::Interpreters { busy, .. }) = &mut this.host_detail {
                            *busy = false;
                        }
                        this.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Starts the conversation's Python or R on the host whose interpreters
    /// are shown, as the WebView's Start on a server's runtime card.
    fn start_on_context(
        &mut self,
        language: RuntimeLanguage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        let Some(HostDetail::Runtimes {
            context,
            request_id,
            starting,
            available,
            ..
        }) = &mut self.host_detail
        else {
            return;
        };
        let allowed = interpreter_available(available, language);
        if starting.is_some() || !allowed {
            return;
        }
        *starting = Some(language);
        let context = context.clone();
        let request_id = request_id.clone();
        let reply = self
            .backend
            .start_editor_runtime(project, session, context.clone(), language);
        self.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.state.current(&selection) {
                    return;
                }
                if let Some(HostDetail::Runtimes {
                    context: shown,
                    request_id: current,
                    starting,
                    ..
                }) = &mut this.host_detail
                    && *shown == context
                    && *current == request_id
                {
                    *starting = None;
                }
                if let Err(error) = result {
                    this.error = Some(error);
                }
                this.load_status(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks before a file the project placed on a host is deleted.
    fn ask_remove_staged(&mut self, file: StagedFile, cx: &mut Context<Self>) {
        if !matches!(
            self.host_detail,
            Some(HostDetail::Placed { busy: false, .. })
        ) {
            return;
        }
        self.staged_removing = Some(file);
        self.layers.open(Layer::ConfirmRemoveStaged);
        cx.notify();
    }

    /// Deletes the file asked about from its host, as the WebView's Delete
    /// from server does, and reads the list again.
    fn remove_staged(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(file)) = (self.state.project.clone(), self.staged_removing.take())
        else {
            return;
        };
        self.layers.close(Layer::ConfirmRemoveStaged);
        let Some(HostDetail::Placed { alias, busy, .. }) = &mut self.host_detail else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        let alias = alias.clone();
        let deleted = file.state != StagedState::Replaced;
        let reply =
            self.backend
                .remove_host_staged_file(project.clone(), alias.clone(), file.id.clone());
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            // Whatever went, the list says what is left.
            let (said, listed) = match result {
                Ok(left) => (Ok(()), Ok(left)),
                Err(error) => (
                    Err(error),
                    receive(backend.host_staged_files(project, alias.clone())).await,
                ),
            };
            let _ = this.update(cx, |this, cx| {
                match said {
                    Ok(()) => {
                        this.notice = Some(if deleted {
                            crate::i18n::fill(
                                tr("{} was deleted from {}."),
                                &[&file.remote_path, &alias],
                            )
                        } else {
                            tr("The record of the replaced copy is closed.").into()
                        })
                    }
                    Err(error) => this.error = Some(error),
                }
                this.show_placed(&alias, listed);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The question before a placed file is deleted: the host, the whole
    /// path, that a folder goes with everything in it, and that it cannot
    /// be undone, with the deletion last in the danger tone.
    pub(super) fn render_remove_staged(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let file = self
            .staged_removing
            .as_ref()
            .filter(|_| self.layers.contains(Layer::ConfirmRemoveStaged))?;
        let HostDetail::Placed { alias, .. } = self.host_detail.as_ref()? else {
            return None;
        };
        let replaced = file.state == StagedState::Replaced;
        Some(
            surfaces::dialog(
                "remove-staged",
                DialogWidth::Narrow,
                if replaced {
                    tr("Close the record of this copy?")
                } else {
                    tr("Delete this file from the host?")
                },
            )
            .child(
                div()
                    .text_sm()
                    .child(crate::settings::staged_question(&alias, file)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::i18n::fill(
                        tr("On {}: {}"),
                        &[&alias, &file.remote_path],
                    )),
            )
            .action(
                Button::new("remove-staged-cancel")
                    .label(tr("Cancel"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.staged_removing = None;
                        this.layers.close(Layer::ConfirmRemoveStaged);
                        cx.notify();
                    })),
            )
            .action(
                Button::new("remove-staged-confirm")
                    .label(if replaced {
                        tr("Close the record")
                    } else {
                        tr("Delete from the host")
                    })
                    .small()
                    .danger()
                    .on_click(cx.listener(|this, _, window, cx| this.remove_staged(window, cx))),
            ),
        )
    }

    /// What is open under `alias`'s card: its runs, or the files the
    /// project placed there.
    fn host_detail_card(
        &self,
        alias: &str,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.context_detail_card(&interpreter_context(alias), now, cx)
    }

    fn context_detail_card(
        &self,
        context: &str,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let detail = self.host_detail.as_ref().filter(|detail| {
            detail.context_id() == context && self.layers.contains(Layer::HostDetail)
        })?;
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let line = |text: String| div().text_xs().text_color(muted).child(text);
        let mut card = surfaces::panel_card("host-detail", cx);
        match detail {
            HostDetail::Runs { runs, .. } => {
                card = card.child(line(
                    tr("The project's runs on this host, newest first.").into(),
                ));
                match runs {
                    None => card = card.child(line(tr("Loading…").into())),
                    Some(Err(error)) => {
                        card = card.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(crate::i18n::host(error)),
                        )
                    }
                    Some(Ok(runs)) if runs.is_empty() => {
                        card = card.child(line(tr("No runs recorded yet.").into()))
                    }
                    Some(Ok(runs)) => {
                        for run in runs.iter().take(HOST_RUNS_SHOWN) {
                            let (status, tone) =
                                crate::present::run_state(&run.status, run.exit_code);
                            card = card.child(
                                div()
                                    .h_flex()
                                    .gap_2()
                                    .child(surfaces::panel_label(run.title.clone()).text_sm())
                                    .child(surfaces::status(status, tone, cx))
                                    .child(line(crate::home::age(now, run.created_at))),
                            );
                        }
                        if runs.len() > HOST_RUNS_SHOWN {
                            card = card.child(line(crate::i18n::fill(
                                tr("{} older runs are not listed."),
                                &[&(runs.len() - HOST_RUNS_SHOWN)],
                            )));
                        }
                    }
                }
            }
            HostDetail::Placed { files, busy, .. } => {
                card = card.child(line(
                    tr("Files the project placed on this host. One no run needs can be deleted from it.")
                        .into(),
                ));
                match files {
                    None => card = card.child(line(tr("Loading…").into())),
                    Some(Err(error)) => {
                        card = card.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(crate::i18n::host(error)),
                        )
                    }
                    Some(Ok(files)) if files.is_empty() => {
                        card = card.child(line(
                            tr("No files from this project are recorded on this host.").into(),
                        ))
                    }
                    Some(Ok(files)) => {
                        for (index, file) in files.iter().enumerate() {
                            let mut about =
                                vec![crate::settings::staged_state(file.state).to_owned()];
                            let source = crate::settings::staged_source(&file.source);
                            if !source.is_empty() {
                                about.push(source.to_owned());
                            }
                            if let Some(size) = file.size_bytes.filter(|size| *size >= 0) {
                                about.push(crate::files::size_label(size as u64));
                            }
                            if let Some(status) = &file.run_status {
                                about.push(crate::present::run_state(status, None).0);
                            }
                            let mut row = div().h_flex().items_start().gap_2().child(
                                div()
                                    .v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .child(file.remote_path.clone()),
                                    )
                                    .child(line(about.join(" · "))),
                            );
                            if file.state != StagedState::Active {
                                let asked = file.clone();
                                row = row.child(
                                    icon_button(
                                        ("staged-remove", index),
                                        "trash",
                                        "Delete from the host…",
                                    )
                                    .xsmall()
                                    .disabled(*busy)
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.ask_remove_staged(asked.clone(), cx)
                                        },
                                    )),
                                );
                            }
                            card = card.child(row);
                        }
                    }
                }
            }
            HostDetail::Runtimes {
                starting,
                available,
                inventory,
                control_busy,
                inspected,
                ..
            } => {
                card = card.child(line(
                    tr("This conversation's Python and R in this environment, the ones the model's tools use there.")
                        .into(),
                ));
                card =
                    card.child(
                        Button::new("runtime-refresh")
                            .label(tr("Refresh"))
                            .xsmall()
                            .ghost()
                            .disabled(control_busy.is_some() || starting.is_some())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reload_host_runtimes(window, cx)
                            })),
                    );
                if let Some(Err(error)) = available {
                    card = card.child(line(crate::i18n::host(error)));
                }
                let rows = self
                    .status
                    .as_ref()
                    .map(|status| status.runtimes.as_slice())
                    .unwrap_or_default();
                for (index, language) in [RuntimeLanguage::Python, RuntimeLanguage::R]
                    .into_iter()
                    .enumerate()
                {
                    let row = runtime_on(rows, context, language);
                    let can_start = interpreter_available(available, language);
                    let mut about = div().v_flex().flex_1().min_w_0();
                    let mut actions = div().h_flex().gap_1();
                    match row {
                        Some(row) => {
                            about = about
                                .child(
                                    surfaces::panel_label(crate::controls::runtime_label(row))
                                        .text_sm(),
                                )
                                .child(line(crate::controls::runtime_detail(row, now)));
                        }
                        None => {
                            about = about
                                .child(
                                    surfaces::panel_label(match language {
                                        RuntimeLanguage::Python => "Python",
                                        RuntimeLanguage::R => "R",
                                    })
                                    .text_sm(),
                                )
                                .child(line(tr(if available.is_none() { "Loading…" } else if can_start { "Not started" } else { "No usable interpreter is known. Set its path or refresh the environment check." }).into()));
                        }
                    }
                    // One not there, or stopped, can be started; one that
                    // runs has its console, and can be stopped.
                    if row.is_none_or(|row| row.state == RuntimeState::Stopped) {
                        actions = actions.child(
                            surfaces::outlined_action(
                                ("host-runtime-start", index),
                                "play",
                                if *starting == Some(language) {
                                    tr("Starting…")
                                } else {
                                    tr("Start")
                                },
                                cx,
                            )
                            .disabled(starting.is_some() || !can_start)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.start_on_context(language, window, cx)
                                },
                            )),
                        );
                    }
                    if let Some(row) = row {
                        if row.state != RuntimeState::Stopped {
                            let id = row.id.clone();
                            actions = actions.child(
                                surfaces::icon_action(
                                    ("host-runtime-console", index),
                                    "terminal",
                                    tr("Its variables, and code of your own to run in it"),
                                    surfaces::IconTone::Faded,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_console(id.clone(), window, cx)
                                    },
                                )),
                            );
                        }
                        if let Some((label, hint)) = crate::controls::runtime_action(row) {
                            let id = row.id.clone();
                            actions = actions.child(
                                surfaces::icon_action(
                                    ("host-runtime-stop", index),
                                    "stop",
                                    format!("{label}: {hint}"),
                                    surfaces::IconTone::Faded,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.stop_runtime(id.clone(), window, cx)
                                    },
                                )),
                            );
                        }
                    }
                    card = card.child(
                        div()
                            .h_flex()
                            .items_start()
                            .gap_2()
                            .child(about)
                            .child(actions),
                    );
                }
                if let Some(Ok(inventory)) = inventory {
                    let others: Vec<_> = inventory
                        .iter()
                        .filter(|row| Some(&row.handle.project_id) != self.state.project.as_ref())
                        .collect();
                    if !others.is_empty() {
                        card = card.child(surfaces::panel_label(tr("Other projects")));
                    }
                    for (index, listed) in others.into_iter().enumerate() {
                        let Ok(row) = RuntimeRow::try_from(&listed.runtime) else {
                            continue;
                        };
                        let (can_inspect, can_restart, control) = listed_runtime_actions(row.state);
                        let busy = control_busy.is_some();
                        let mut item = div()
                            .v_flex()
                            .gap_1()
                            .child(surfaces::panel_label(runtime_owner_title(listed)).text_sm())
                            .child(line(crate::controls::runtime_label(&row)))
                            .child(line(crate::controls::runtime_detail(&row, now)));
                        let mut actions = div().h_flex().flex_wrap().gap_1();
                        let handle = listed.handle.clone();
                        actions = actions.child(
                            Button::new(("other-runtime-open", index))
                                .label(tr("Open conversation"))
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_session(
                                        handle.project_id.clone(),
                                        handle.session_id.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        );
                        let handle = listed.handle.clone();
                        actions = actions.child(
                            Button::new(("other-runtime-inspect", index))
                                .label(tr("Inspect variables"))
                                .xsmall()
                                .ghost()
                                .disabled(busy || !can_inspect)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.inspect_other_runtime(handle.clone(), window, cx)
                                })),
                        );
                        let handle = listed.handle.clone();
                        actions = actions.child(
                            Button::new(("other-runtime-restart", index))
                                .label(tr("Restart"))
                                .xsmall()
                                .ghost()
                                .disabled(busy || !can_restart)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.control_other_runtime(
                                        handle.clone(),
                                        RuntimeControl::Restart,
                                        window,
                                        cx,
                                    )
                                })),
                        );
                        if let Some(control) = control {
                            let handle = listed.handle.clone();
                            actions = actions.child(
                                Button::new(("other-runtime-control", index))
                                    .label(tr(if control == RuntimeControl::Dismiss {
                                        "Dismiss"
                                    } else {
                                        "Stop"
                                    }))
                                    .xsmall()
                                    .ghost()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.control_other_runtime(
                                            handle.clone(),
                                            control,
                                            window,
                                            cx,
                                        )
                                    })),
                            );
                        }
                        item = item.child(actions);
                        if let Some(inspection) =
                            inspected.as_ref().filter(|i| i.handle == listed.handle)
                        {
                            match &inspection.objects {
                                None => item = item.child(line(tr("Loading…").into())),
                                Some(Err(error)) => {
                                    item = item.child(line(crate::i18n::host(error)))
                                }
                                Some(Ok(objects)) => {
                                    item = item.child(line(crate::i18n::fill(
                                        tr("Variables: {}"),
                                        &[&objects.total_count],
                                    )));
                                    for object in &objects.objects {
                                        let size = object
                                            .size_bytes
                                            .map(crate::files::size_label)
                                            .map(|size| format!(" · {size}"))
                                            .unwrap_or_default();
                                        item = item.child(line(format!(
                                            "{} · {}{size}: {}",
                                            object.name, object.type_name, object.summary
                                        )));
                                    }
                                }
                            }
                        }
                        card = card.child(item);
                    }
                }
            }
            HostDetail::Interpreters { kept, busy, .. } => {
                card = card.child(line(
                    tr(if context == "local" { "Python and Rscript paths on this computer, shared with Settings. Leave empty for detected or managed interpreters. Existing interpreters keep their paths until restarted." } else { "Python and Rscript paths in this environment. Leave empty to use what its last check found. Existing interpreters keep their paths until restarted." })
                        .into(),
                ));
                match kept {
                    None => card = card.child(line(tr("Loading…").into())),
                    Some(Err(error)) => {
                        card = card.child(
                            div()
                                .text_xs()
                                .text_color(danger)
                                .child(crate::i18n::host(error)),
                        )
                    }
                    Some(Ok(_)) => {
                        card = card
                            .child(line(tr("Python executable").into()))
                            .child(surfaces::input(&self.interpreter_fields[0], cx).small())
                            .child(line(tr("Rscript executable").into()))
                            .child(surfaces::input(&self.interpreter_fields[1], cx).small())
                            .child(line(
                                tr("One already running keeps its interpreter until it is restarted.")
                                    .into(),
                            ))
                            .child(
                                div()
                                    .h_flex()
                                    .gap_1()
                                    .pt_1()
                                    .child(
                                        Button::new("host-interpreters-save")
                                            .label(tr("Save"))
                                            .xsmall()
                                            .primary()
                                            .disabled(*busy)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save_interpreters(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("host-interpreters-cancel")
                                            .label(tr("Cancel"))
                                            .xsmall()
                                            .ghost()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.host_detail = None;
                                                this.layers.close(Layer::HostDetail);
                                                cx.notify();
                                            })),
                                    ),
                            );
                    }
                }
            }
        }
        Some(card)
    }

    /// Reads which hosts the open conversation may run on.
    pub(super) fn load_conversation_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            self.conversation_hosts = None;
            return;
        };
        let reply = self.backend.conversation_hosts(project, session);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if !this.state.current(&selection) {
                    return;
                }
                match result {
                    Ok(hosts) => this.conversation_hosts = Some(hosts),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attach_host(
        &mut self,
        alias: String,
        attached: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        if self.hosts_busy {
            return;
        }
        self.hosts_busy = true;
        self.error = None;
        let reply = self
            .backend
            .set_conversation_host(project, session, alias, attached);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                this.hosts_busy = false;
                if !this.state.current(&selection) {
                    return;
                }
                match result {
                    Ok(hosts) => this.conversation_hosts = Some(hosts),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Opens the storage form on `alias`, filled with what the project
    /// keeps there, or closes it when it is open on that host.
    fn toggle_host_storage(&mut self, alias: String, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .storage_host
            .as_ref()
            .is_some_and(|(open, _)| *open == alias)
        {
            self.storage_host = None;
            self.layers.close(Layer::HostStorageForm);
            cx.notify();
            return;
        }
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.error = None;
        // One thing under a card at a time.
        self.host_detail = None;
        self.staged_removing = None;
        self.layers.close(Layer::HostDetail);
        let reply = self.backend.host_storage(project, alias.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(storage) => this.show_host_storage(alias, storage, window, cx),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_host_storage(
        &mut self,
        alias: String,
        storage: wisp_server::desktop::HostStorage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (field, value) in self.storage_fields.iter().zip([
            storage.data_root,
            storage.workdir_root,
            storage.results_dir,
        ]) {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.storage_host = Some((alias, storage.saved));
        self.layers.open(Layer::HostStorageForm);
    }

    fn save_host_storage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some((alias, _))) =
            (self.state.project.clone(), self.storage_host.clone())
        else {
            return;
        };
        let [data_root, workdir_root, results_dir] =
            [0, 1, 2].map(|at| self.storage_fields[at].read(cx).value().to_string());
        self.error = None;
        let reply = self.backend.set_host_storage(
            project,
            alias.clone(),
            wisp_server::desktop::HostStorage {
                data_root,
                workdir_root,
                results_dir,
                saved: true,
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(storage) => {
                        this.show_host_storage(alias, storage, window, cx);
                        this.notice =
                            Some(tr("Where the project keeps things there is saved.").into());
                    }
                    // The form stays open with what was typed.
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Where the project keeps things on the host whose form is open.
    fn host_storage_form(&self, saved: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let muted = cx.theme().muted_foreground;
        let label = |text: &'static str| div().text_xs().text_color(muted).child(text);
        surfaces::panel_card("host-storage-form", cx)
            .child(div().text_xs().text_color(muted).child(if saved {
                tr("Saved for this project.")
            } else {
                tr("The defaults, until saved for this project.")
            }))
            .child(label(tr(
                "Uploaded data goes to (a whole path, or under ~/)",
            )))
            .child(surfaces::input(&self.storage_fields[0], cx).small())
            .child(label(tr("Run folders are made under (in the home folder)")))
            .child(surfaces::input(&self.storage_fields[1], cx).small())
            .child(label(tr("Results come back into (in the project)")))
            .child(surfaces::input(&self.storage_fields[2], cx).small())
            .child(
                div()
                    .h_flex()
                    .gap_1()
                    .pt_1()
                    .child(
                        Button::new("host-storage-save")
                            .label(tr("Save"))
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_host_storage(window, cx)
                            })),
                    )
                    .child(
                        Button::new("host-storage-cancel")
                            .label(tr("Cancel"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.storage_host = None;
                                this.layers.close(Layer::HostStorageForm);
                                cx.notify();
                            })),
                    ),
            )
    }

    /// One place work can run: what it is, how its last check went, and
    /// what can be done with it.
    fn host_card(
        &self,
        index: usize,
        alias: Option<&str>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = cx.theme().muted_foreground;
        let runs_on = self
            .status
            .as_ref()
            .map(|status| status.options.runs_on.as_str())
            .unwrap_or_default();
        let environments = self.environments.as_ref();
        let mut heading = div().h_flex().gap_2().child(surfaces::panel_label(
            alias.map_or_else(|| tr("This computer").to_owned(), str::to_owned),
        ));
        let mut card = surfaces::panel_entry(cx);
        let mut actions = div().h_flex().flex_wrap().gap_1();
        match alias {
            None => {
                heading = heading.child(chip(tr("Always"), Tone::Success, cx));
                card = card
                    .child(heading)
                    .child(div().text_xs().text_color(muted).child(tr(
                        "The shell runs here, and Python and R unless they are sent to a host.",
                    )));
                actions = actions
                    .child(
                        Button::new("host-local-terminal")
                            .icon(glyph("terminal"))
                            .label(tr("Terminal"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_terminal_in(None, None, window, cx)
                            })),
                    )
                    .child(
                        Button::new("host-local-files")
                            .icon(glyph("folder"))
                            .label(tr("Files"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.leave_host();
                                this.show_panel_tab(PanelTab::Files, window, cx)
                            })),
                    );
                actions = actions
                    .child(
                        Button::new("local-runtimes")
                            .icon(glyph("runtime-panel"))
                            .label(tr("Runtimes"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_host_detail(
                                    String::new(),
                                    DetailKind::Runtimes,
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .child(
                        Button::new("local-interpreters")
                            .icon(glyph("edit"))
                            .label(tr("Interpreter paths"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_host_detail(
                                    String::new(),
                                    DetailKind::Interpreters,
                                    window,
                                    cx,
                                )
                            })),
                    );
                return card
                    .child(actions)
                    .children(self.host_detail_card("", now, cx));
            }
            Some(alias) => {
                let attached = self
                    .conversation_hosts
                    .as_ref()
                    .is_some_and(|hosts| hosts.iter().any(|host| host == alias));
                if runs_on == alias {
                    heading = heading.child(chip(tr("New work runs here"), Tone::Active, cx));
                }
                heading = heading.child(if attached {
                    surfaces::status(tr("Attached"), Tone::Success, cx)
                } else {
                    surfaces::status(tr("Not attached"), Tone::Neutral, cx)
                });
                let host = environments
                    .and_then(|view| view.hosts.iter().find(|host| host.alias == alias));
                let address = host
                    .map(|host| match (host.user.as_str(), host.host_name.as_str()) {
                        ("", "") => String::new(),
                        ("", name) => name.to_owned(),
                        (user, "") => format!("{user}@"),
                        (user, name) => format!("{user}@{name}"),
                    })
                    .unwrap_or_default();
                let check = environments
                    .and_then(|view| view.checks.iter().find(|check| check.alias == alias));
                let checking = self.env_checking.contains(alias);
                card = card.child(heading);
                if !address.is_empty() {
                    card = card.child(div().text_xs().text_color(muted).child(address));
                }
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(settings::check_line(check, checking, now)),
                );
                if let Some(caution) = settings::host_caution(check) {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(tr(caution)),
                    );
                }
                // The interpreters its last check found there.
                if let Some(found) = check
                    .and_then(|check| check.found.as_ref())
                    .and_then(settings::host_interpreters)
                {
                    card = card.child(div().text_xs().text_color(muted).child(found));
                }
                let (toggled, checked, terminal, browsed, stored, ran, placed) = (
                    alias.to_owned(),
                    alias.to_owned(),
                    format!("ssh:{alias}"),
                    alias.to_owned(),
                    alias.to_owned(),
                    alias.to_owned(),
                    alias.to_owned(),
                );
                let (interpreted, configured) = (alias.to_owned(), alias.to_owned());
                let mut attach = Button::new(("host-attach", index))
                    .label(if attached {
                        tr("Take away")
                    } else {
                        tr("Attach it")
                    })
                    .xsmall()
                    .disabled(self.hosts_busy || self.conversation_hosts.is_none())
                    .tooltip(if attached {
                        tr("The conversation's work no longer runs on this host")
                    } else {
                        tr("Let the conversation's work run on this host")
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.attach_host(toggled.clone(), !attached, window, cx)
                    }));
                if !attached {
                    attach = attach.primary();
                }
                actions = actions
                    .child(attach)
                    .child(
                        icon_button(("host-check", index), "refresh", tr("Check it now"))
                            .xsmall()
                            .disabled(checking)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.check_environment(checked.clone(), window, cx)
                            })),
                    )
                    .child(
                        icon_button(("host-terminal", index), "terminal", tr("A terminal there"))
                            .xsmall()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_terminal_in(Some(terminal.clone()), None, window, cx)
                            })),
                    )
                    .child(
                        icon_button(
                            ("host-storage", index),
                            "database",
                            tr("Where the project keeps things there"),
                        )
                        .xsmall()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.toggle_host_storage(stored.clone(), window, cx)
                            },
                        )),
                    )
                    .child(
                        icon_button(("host-files", index), "folder", tr("Look at its folders"))
                            .xsmall()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.show_panel_tab(PanelTab::Files, window, cx);
                                this.browse_host(browsed.clone(), String::new(), window, cx)
                            })),
                    )
                    .child(
                        icon_button(
                            ("host-runtimes", index),
                            "runtime-panel",
                            "This conversation's Python and R there",
                        )
                        .xsmall()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.toggle_host_detail(
                                    interpreted.clone(),
                                    DetailKind::Runtimes,
                                    window,
                                    cx,
                                )
                            },
                        )),
                    )
                    .child(
                        icon_button(
                            ("host-interpreters", index),
                            "edit",
                            "The Python and Rscript used there",
                        )
                        .xsmall()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.toggle_host_detail(
                                    configured.clone(),
                                    DetailKind::Interpreters,
                                    window,
                                    cx,
                                )
                            },
                        )),
                    )
                    .child(
                        icon_button(("host-runs", index), "list", "The project's runs there")
                            .xsmall()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_host_detail(ran.clone(), DetailKind::Runs, window, cx)
                            })),
                    )
                    .child(
                        icon_button(
                            ("host-placed", index),
                            "archive",
                            "Files the project placed there",
                        )
                        .xsmall()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.toggle_host_detail(
                                    placed.clone(),
                                    DetailKind::Placed,
                                    window,
                                    cx,
                                )
                            },
                        )),
                    );
                if let Some(detail) = self.host_detail_card(alias, now, cx) {
                    return card.child(actions).child(detail);
                }
                let storage_open = self
                    .storage_host
                    .as_ref()
                    .filter(|(open, _)| open == alias)
                    .map(|(_, saved)| *saved);
                if let Some(saved) = storage_open
                    && self.layers.contains(Layer::HostStorageForm)
                {
                    return card.child(actions).child(self.host_storage_form(saved, cx));
                }
            }
        }
        card.child(actions)
    }

    fn find_wsl_in_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let reply = self.backend.import_wsl_contexts();
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = result {
                    this.error = Some(error);
                }
                this.load_environments(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn wsl_card(&self, index: usize, context: &str, now: i64, cx: &mut Context<Self>) -> Div {
        let check = self
            .environments
            .as_ref()
            .and_then(|view| view.checks.iter().find(|check| check.alias == context));
        let checking = self.env_checking.contains(context);
        let muted = cx.theme().muted_foreground;
        let mut card = surfaces::panel_entry(cx)
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(surfaces::panel_label(
                        context.strip_prefix("wsl:").unwrap_or(context).to_owned(),
                    ))
                    .child(chip("WSL", Tone::Neutral, cx)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(settings::check_line(check, checking, now)),
            );
        if let Some(caution) = settings::host_caution(check) {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(tr(caution)),
            );
        }
        if let Some(found) = check
            .and_then(|check| check.found.as_ref())
            .and_then(settings::host_interpreters)
        {
            card = card.child(div().text_xs().text_color(muted).child(found));
        }
        let (checked, terminal, runtimes, paths) = (
            context.to_owned(),
            context.to_owned(),
            context.to_owned(),
            context.to_owned(),
        );
        let actions = div()
            .h_flex()
            .flex_wrap()
            .gap_1()
            .child(
                Button::new(("wsl-check", index))
                    .icon(glyph("refresh"))
                    .label(tr("Check"))
                    .xsmall()
                    .ghost()
                    .disabled(checking)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.check_environment(checked.clone(), window, cx)
                    })),
            )
            .child(
                Button::new(("wsl-terminal", index))
                    .icon(glyph("terminal"))
                    .label(tr("Terminal"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_terminal_in(Some(terminal.clone()), None, window, cx)
                    })),
            )
            .child(
                Button::new(("wsl-runtimes", index))
                    .icon(glyph("runtime-panel"))
                    .label(tr("Runtimes"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_context_detail(
                            runtimes.clone(),
                            DetailKind::Runtimes,
                            window,
                            cx,
                        )
                    })),
            )
            .child(
                Button::new(("wsl-interpreters", index))
                    .icon(glyph("edit"))
                    .label(tr("Interpreter paths"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_context_detail(
                            paths.clone(),
                            DetailKind::Interpreters,
                            window,
                            cx,
                        )
                    })),
            );
        card.child(actions)
            .children(self.context_detail_card(context, now, cx))
    }

    pub(super) fn render_hosts_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or(0);
        let mut list = div()
            .id("hosts")
            .v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if let Some(error) = &self.error {
            list = list.child(div().px_3().pt_3().child(error_banner(error, cx)));
        }
        if self.state.session.is_none() {
            return list
                .child(surfaces::panel_empty(
                    tr("Open a conversation to choose where its work may run."),
                    cx,
                ))
                .into_any_element();
        }
        list = list
            .child(
                surfaces::panel_note(
                    tr(
                        "Where this conversation's work may run. This computer always may; an SSH \
                 host must be attached first.",
                    ),
                    cx,
                )
                .pb_1(),
            )
            .child(self.host_card(0, None, now, cx));
        if cfg!(windows) {
            list = list.child(
                div()
                    .h_flex()
                    .flex_wrap()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(surfaces::panel_label("WSL"))
                    .child(
                        Button::new("hosts-find-wsl")
                            .icon(glyph("refresh"))
                            .label(tr("Find installed distributions"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.find_wsl_in_panel(window, cx);
                            })),
                    ),
            );
            let distributions = self
                .environments
                .as_ref()
                .map(|view| view.wsl.as_slice())
                .unwrap_or_default();
            if distributions.is_empty() {
                list = list.child(surfaces::panel_empty(
                    tr("No WSL distribution is registered."),
                    cx,
                ));
            }
            for (index, context) in distributions.iter().enumerate() {
                list = list.child(self.wsl_card(index, context, now, cx));
            }
        }
        let aliases: Vec<String> = self
            .environments
            .as_ref()
            .map(|view| view.hosts.iter().map(|host| host.alias.clone()).collect())
            .unwrap_or_default();
        if aliases.is_empty() {
            list = list.child(
                surfaces::panel_empty(tr("No SSH host is saved yet."), cx).child(
                    Button::new("hosts-add")
                        .icon(glyph("server"))
                        .label(tr("Add one in Settings"))
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_settings(window, cx);
                            this.show_settings_section(Section::Environments, window, cx)
                        })),
                ),
            );
        }
        for (index, alias) in aliases.iter().enumerate() {
            list = list.child(self.host_card(index + 1, Some(alias), now, cx));
        }
        list.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RuntimeLanguage, RuntimeRow, RuntimeState, interpreter_available, interpreter_context,
        runtime_on,
    };

    #[test]
    fn interpreter_forms_use_context_ids_and_ignore_other_or_reopened_forms() {
        use super::HostDetail;
        let form = |context: &str, request: &str| HostDetail::Interpreters {
            context: context.into(),
            request_id: request.into(),
            kept: None,
            busy: false,
        };
        let wsl = form("wsl:Ubuntu", "first");
        assert_eq!(wsl.context_id(), "wsl:Ubuntu");
        assert!(wsl.accepts_interpreters("wsl:Ubuntu", "first"));
        assert!(!wsl.accepts_interpreters("ssh:Ubuntu", "first"));
        assert!(!wsl.accepts_interpreters("local", "first"));
        assert!(!form("wsl:Ubuntu", "reopened").accepts_interpreters("wsl:Ubuntu", "first"));
        let placed = HostDetail::Placed {
            alias: "wsl:Ubuntu".into(),
            files: None,
            busy: false,
        };
        assert_eq!(placed.context_id(), "ssh:wsl:Ubuntu");
        assert!(!placed.accepts_interpreters("wsl:Ubuntu", "first"));
        assert_eq!(interpreter_context("wsl:Ubuntu"), "ssh:wsl:Ubuntu");
        let rows = [
            row("local", "local", RuntimeLanguage::Python),
            row("ssh", "ssh:Ubuntu", RuntimeLanguage::Python),
            row("wsl", "wsl:Ubuntu", RuntimeLanguage::Python),
        ];
        assert_eq!(
            runtime_on(&rows, &wsl.context_id(), RuntimeLanguage::Python)
                .unwrap()
                .id,
            "wsl"
        );
    }

    #[test]
    fn other_project_cards_keep_owner_labels_and_only_offer_valid_controls() {
        use super::{listed_runtime_actions, runtime_owner_title};
        use wisp_dto::native_runtimes::{ListedRuntime, RuntimeControl};
        let mut listed: ListedRuntime = serde_json::from_value(serde_json::json!({
            "handle": {"project_id":"p", "session_id":"s", "scope_key":"mainline", "context_id":"local", "runtime_id":"r", "generation":1},
            "project_name":"Project B", "session_title":"Analysis B",
            "runtime": {"runtimeId":"r", "key":{"projectId":"folder", "contextId":"local", "language":"python"}, "status":"ready", "generation":1, "startedAtMs":0, "lastActivityAtMs":0}
        })).unwrap();
        assert_eq!(runtime_owner_title(&listed), "Project B · Analysis B");
        listed.project_name.clear();
        listed.session_title = " ".into();
        assert_eq!(runtime_owner_title(&listed), "p · s");
        assert_eq!(
            listed_runtime_actions(RuntimeState::Starting),
            (false, false, Some(RuntimeControl::Stop))
        );
        assert_eq!(
            listed_runtime_actions(RuntimeState::Ready),
            (true, true, Some(RuntimeControl::Stop))
        );
        assert_eq!(
            listed_runtime_actions(RuntimeState::Busy),
            (true, true, Some(RuntimeControl::Stop))
        );
        assert_eq!(
            listed_runtime_actions(RuntimeState::Stopping),
            (false, false, None)
        );
        assert_eq!(
            listed_runtime_actions(RuntimeState::Stopped),
            (false, true, Some(RuntimeControl::Dismiss))
        );
    }

    #[test]
    fn runtime_cards_wait_for_availability_and_keep_local_separate_from_a_host_named_local() {
        assert_eq!(interpreter_context(""), "local");
        assert_eq!(interpreter_context("local"), "ssh:local");
        assert_eq!(interpreter_context("lab"), "ssh:lab");
        for state in [
            None,
            Some(Err("removed environment".into())),
            Some(Ok(Default::default())),
        ] {
            assert!(!interpreter_available(&state, RuntimeLanguage::Python));
            assert!(!interpreter_available(&state, RuntimeLanguage::R));
        }
        let python = Some(Ok(wisp_dto::native_runtimes::InterpreterAvailability {
            python: true,
            r: false,
        }));
        assert!(interpreter_available(&python, RuntimeLanguage::Python));
        assert!(!interpreter_available(&python, RuntimeLanguage::R));
    }

    fn row(id: &str, context: &str, language: RuntimeLanguage) -> RuntimeRow {
        RuntimeRow {
            id: id.into(),
            language,
            context: context.into(),
            state: RuntimeState::Ready,
            interpreter: None,
            version: None,
            memory_bytes: None,
            last_error: None,
            process_id: None,
            generation: 1,
            started_at_ms: 0,
            last_activity_at_ms: 0,
        }
    }

    #[test]
    fn a_hosts_card_shows_the_conversations_latest_interpreter_there_of_each_language() {
        let rows = [
            row("old", "ssh:gpu", RuntimeLanguage::Python),
            row("here", "local", RuntimeLanguage::Python),
            row("new", "ssh:gpu", RuntimeLanguage::Python),
            row("other", "ssh:cpu", RuntimeLanguage::R),
        ];
        let id =
            |context, language| runtime_on(&rows, context, language).map(|row| row.id.as_str());
        assert_eq!(id("ssh:gpu", RuntimeLanguage::Python), Some("new"));
        // R runs on another host only, and this computer's is its own.
        assert_eq!(id("ssh:gpu", RuntimeLanguage::R), None);
        assert_eq!(id("ssh:cpu", RuntimeLanguage::R), Some("other"));
        assert_eq!(id("local", RuntimeLanguage::Python), Some("here"));
    }
}
