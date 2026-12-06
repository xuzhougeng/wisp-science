//! The dialog that recovers conversations from a workspace folder that is
//! not a project here: choose the folder, see which conversations would
//! come back and which archives would be left behind and why, name the
//! project, confirm, and see what came. It joins the Escape stack as
//! `Layer::WorkspaceRecovery`; a recovery under way keeps it open.
use std::path::PathBuf;

use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};

use super::{
    Workspace,
    shell::error_banner,
    surfaces::{self, DialogWidth},
};
use crate::{
    backend::receive,
    home,
    layers::Layer,
    workspace_recovery::{self, Stage},
};

impl Workspace {
    /// Opens the dialog and asks for the folder at once.
    pub(super) fn open_workspace_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.close(Layer::Palette);
        self.layers.open(Layer::WorkspaceRecovery);
        self.workspace_recovery.close();
        self.workspace_recovery_name
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.choose_recovery_folder(window, cx);
        cx.notify();
    }

    /// Asks for the workspace folder, in the system's dialog, then reads it.
    fn choose_recovery_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace_recovery.busy() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose a workspace folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.layers.contains(Layer::WorkspaceRecovery) {
                    this.read_recovery_folder(folder, window, cx);
                }
            });
        })
        .detach();
    }

    /// Lists what `folder` would bring back and leave behind.
    fn read_recovery_folder(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_recovery.busy() {
            return;
        }
        let ticket = self.workspace_recovery.read(folder.clone());
        let reply = self.backend.preview_workspace_recovery(folder);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(name) = this.workspace_recovery.read_finished(ticket, result) {
                    this.workspace_recovery_name.update(cx, |input, cx| {
                        input.set_value(name, window, cx);
                        input.focus(window, cx);
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Recovers what the preview shows into a project with the name typed.
    fn recover_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .workspace_recovery_name
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let Some((folder, ticket)) = self.workspace_recovery.start(&name) else {
            return;
        };
        let reply = self.backend.recover_workspace(folder, name);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let made = result.is_ok();
                this.workspace_recovery.recovery_finished(ticket, result);
                if made {
                    // The home page lists the new project whether or not
                    // the dialog is still there.
                    this.load_projects(window, cx);
                    this.load_recent(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Opens the project a recovery made, closing the dialog.
    fn open_recovered_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self
            .workspace_recovery
            .recovered()
            .map(|done| done.project_id.clone())
        else {
            return;
        };
        self.close_workspace_recovery(cx);
        self.enter_project(id, window, cx);
    }

    pub(super) fn close_workspace_recovery(&mut self, cx: &mut Context<Self>) {
        if self.workspace_recovery.holds() {
            return;
        }
        if self.layers.close(Layer::WorkspaceRecovery) {
            self.workspace_recovery.close();
            cx.notify();
        }
    }

    pub(super) fn render_workspace_recovery(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let recovery = &self.workspace_recovery;
        let busy = recovery.busy();
        let home_dir = dirs::home_dir().map(|path| path.to_string_lossy().into_owned());
        let mut card = surfaces::dialog(
            "workspace-recovery",
            DialogWidth::Regular,
            tr("Recover conversations from a workspace"),
        )
        .gap_3()
        .close_on_click_outside(cx.listener(|this, _, _, cx| this.close_workspace_recovery(cx)))
        .child(div().text_sm().text_color(muted).child(tr(
            "Brings back the conversations a workspace folder keeps in .wisp/history, as a new \
             project on that folder. Only their messages come back: runs, reviews and other \
             records kept only in a project's database do not. The archives are only read, \
             never changed.",
        )));
        let place = recovery.folder.as_ref().map_or_else(
            || tr("Choose the workspace folder to look in.").to_owned(),
            |path| home::short_path(&path.to_string_lossy(), home_dir.as_deref()),
        );
        card = card.child(
            div()
                .h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(place),
                )
                .child(
                    Button::new("workspace-recovery-choose")
                        .label(tr("Choose folder…"))
                        .xsmall()
                        .ghost()
                        .disabled(busy || recovery.recovered().is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_recovery_folder(window, cx)
                        })),
                ),
        );
        if let Some(error) = &recovery.error {
            card = card.child(error_banner(error, cx));
        }
        if recovery.stage == Stage::Reading {
            card = card.child(div().text_sm().text_color(muted).child(tr("Looking…")));
        }
        if let Some(done) = recovery.recovered() {
            card = card.child(div().text_sm().child(workspace_recovery::outcome(done)));
        }
        if let Some(scan) = recovery.scan() {
            if recovery.recovered().is_none() {
                card = card.child(
                    div()
                        .v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(muted).child(tr("Project name")))
                        .child(
                            surfaces::input(&self.workspace_recovery_name, cx)
                                .small()
                                .disabled(busy),
                        ),
                );
            }
            card = card.child(div().text_sm().child(workspace_recovery::summary(scan)));
            if scan.sessions.is_empty() {
                card = card.child(error_banner(
                    tr("No conversation in this folder can be recovered."),
                    cx,
                ));
            } else {
                let now = super::shell::unix_now();
                let rows = scan.sessions.iter().enumerate().map(|(index, session)| {
                    let title = if session.title.is_empty() {
                        session.source_path.clone()
                    } else {
                        session.title.clone()
                    };
                    surfaces::record_row(("workspace-recovery-session", index), title)
                        .time(home::clock(now, session.updated_at))
                        .icon("chat")
                        .value(session.message_count.to_string())
                });
                card = card
                    .child(surfaces::section_eyebrow(
                        tr("Will come back"),
                        Some(scan.sessions.len()),
                        cx,
                    ))
                    .child(surfaces::record_group(rows, cx));
            }
            if !scan.skipped.is_empty() {
                card = card.child(surfaces::section_eyebrow(
                    tr("Left behind"),
                    Some(scan.skipped.len()),
                    cx,
                ));
                for (index, skip) in scan.skipped.iter().enumerate() {
                    card = card.child(
                        div()
                            .id(("workspace-recovery-skip", index))
                            .text_xs()
                            .text_color(muted)
                            .child(workspace_recovery::skip_line(skip)),
                    );
                }
            }
        }
        let name_typed = self.workspace_recovery_name.read(cx).value().to_string();
        let count = recovery.scan().map_or(0, |scan| scan.sessions.len());
        card = card.action(
            Button::new("workspace-recovery-close")
                .label(tr("Close"))
                .small()
                .disabled(recovery.holds())
                .on_click(cx.listener(|this, _, _, cx| this.close_workspace_recovery(cx))),
        );
        if recovery.recovered().is_some() {
            card.action(
                Button::new("workspace-recovery-open")
                    .label(tr("Open project"))
                    .small()
                    .primary()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_recovered_project(window, cx)),
                    ),
            )
        } else {
            card.when(recovery.scan().is_some(), |card| {
                card.action(
                    Button::new("workspace-recovery-recover")
                        .label(if recovery.holds() {
                            tr("Recovering…").to_owned()
                        } else {
                            crate::i18n::fill(tr("Recover {}"), &[&count])
                        })
                        .small()
                        .primary()
                        .disabled(!recovery.can_recover(&name_typed))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.recover_workspace(window, cx)),
                        ),
                )
            })
        }
    }
}
