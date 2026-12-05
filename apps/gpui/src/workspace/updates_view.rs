//! Native update notes, download and a separate install/restart confirmation.
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_dto::native_updates::Phase;

use super::{
    Workspace,
    shell::{error_banner, glyph},
    surfaces::{self, DialogWidth},
};
use crate::{
    app_updates::{self, Action, Installation, Updates},
    i18n::tr,
    layers::Layer,
};

impl Workspace {
    /// Called synchronously for every window, including hidden file drafts.
    pub(crate) fn update_unsaved(&self, cx: &App) -> bool {
        !self.file_drafts.is_empty()
            || self.file_edit.as_ref().is_some_and(|edit| {
                edit.saving
                    || edit.dirty
                    || crate::files::is_dirty(&edit.base, &self.file_view.read(cx).value())
            })
            || !self.composer.read(cx).value().trim().is_empty()
            || self.state.has_other_drafts()
            || self.chips.values().any(|chips| !chips.chips().is_empty())
            || self.pending
            || self.timer_editor.row.is_some()
            || self.timer_busy
            || self.archive_busy()
            || self.archive_needs_asking(cx)
    }

    pub(super) fn open_native_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.close(Layer::Palette);
        self.layers.close(Layer::ConfirmInstallUpdate);
        self.layers.open(Layer::AppUpdate);
        self.update_confirmation = None;
        // No editor or terminal keeps keys while a native update dialog is open.
        window.blur();
        cx.notify();
    }

    fn close_native_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Clicking the parent while confirmation is visible closes only the child.
        if self.layers.contains(Layer::ConfirmInstallUpdate) {
            self.layers.close(Layer::ConfirmInstallUpdate);
        } else {
            self.layers.close(Layer::AppUpdate);
            self.focus_composer(window, cx);
        }
        self.update_confirmation = None;
        cx.notify();
    }

    pub(super) fn native_update_card(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let state = app_updates::state(cx);
        let offer = state.snapshot.as_ref()?.offer.as_ref()?;
        if state.dismissed.as_deref() == Some(&offer.version) {
            return None;
        }
        Some(
            surfaces::card("native-update-card", cx)
                .p_2()
                .v_flex()
                .gap_2()
                .child(state.note())
                .child(
                    div()
                        .h_flex()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            Button::new("native-update-open")
                                .label(tr("View update"))
                                .icon(glyph("download"))
                                .small()
                                .outline()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_native_update(window, cx)
                                })),
                        )
                        .child(
                            Button::new("native-update-later")
                                .label(tr("Not now"))
                                .small()
                                .ghost()
                                .on_click(cx.listener(|_, _, _, cx| {
                                    let updates = cx.global_mut::<Updates>();
                                    updates.state.dismissed = updates
                                        .state
                                        .snapshot
                                        .as_ref()
                                        .and_then(|s| s.offer.as_ref())
                                        .map(|o| o.version.clone());
                                    cx.refresh_windows();
                                })),
                        )
                        .child(
                            Button::new("native-update-never")
                                .label(tr("Don't check at start"))
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_update_at_start(false, window, cx)
                                })),
                        ),
                ),
        )
    }

    pub(super) fn native_update_actions(&self, cx: &mut Context<Self>) -> Div {
        let disabled = app_updates::state(cx).pending;
        div()
            .h_flex()
            .gap_1()
            .child(
                Button::new("native-update-check")
                    .label(tr("Check for updates"))
                    .small()
                    .outline()
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, window, cx| this.check_for_update(window, cx))),
            )
            .child(
                Button::new("native-update-details")
                    .label(tr("View update"))
                    .small()
                    .ghost()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_native_update(window, cx)),
                    ),
            )
    }

    pub(super) fn render_native_update(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = app_updates::state(cx);
        let snapshot = state.snapshot.clone();
        let pending = state.pending;
        let error = state
            .error
            .clone()
            .or_else(|| snapshot.as_ref().and_then(|s| s.error.clone()));
        let mut dialog = surfaces::dialog("native-update", DialogWidth::Regular, tr("GPUI update"))
            .close_button("native-update-close", cx.listener(|this, _, window, cx| this.close_native_update(window, cx)))
            .close_on_click_outside(cx.listener(|this, _, window, cx| this.close_native_update(window, cx)))
            .child(state.note())
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(tr("Checking only reads release information. Downloading does not install the update.")));
        if let Some(snapshot) = &snapshot {
            dialog = dialog.child(format!("{} {}", tr("Installed version:"), snapshot.current));
            if let Some(offer) = &snapshot.offer {
                // Signed text is rendered natively as text, never as HTML or a WebView.
                dialog = dialog.child(div().text_sm().child(offer.notes.clone()));
                let url = offer.release_url.clone();
                dialog = dialog.action(
                    Button::new("native-update-release")
                        .label(tr("Open releases"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                );
            }
        }
        if let Some(error) = error {
            dialog = dialog.child(error_banner(&crate::i18n::host(&error), cx));
        }
        dialog = dialog.action(
            Button::new("native-update-dismiss")
                .label(tr("Not now"))
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.close_native_update(window, cx))),
        );
        match snapshot.as_ref().map(|s| s.phase) {
            Some(Phase::Checking | Phase::Downloading | Phase::Verifying) => {
                let operation = snapshot.as_ref().unwrap().operation;
                dialog = dialog.action(
                    Button::new("native-update-cancel")
                        .label(tr("Cancel"))
                        .small()
                        .outline()
                        .disabled(pending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            app_updates::request(
                                Action::Cancel(operation),
                                this.backend.clone(),
                                cx,
                            )
                        })),
                );
            }
            Some(Phase::Ready) => {
                dialog = dialog.action(
                    Button::new("native-update-install")
                        .label(tr("Install and restart…"))
                        .small()
                        .primary()
                        .disabled(pending)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(confirmed) = app_updates::state(cx).confirmation() {
                                this.update_confirmation = Some(confirmed);
                                this.layers.open(Layer::ConfirmInstallUpdate);
                                window.blur();
                                cx.notify();
                            }
                        })),
                );
            }
            Some(Phase::Available | Phase::Failed)
                if snapshot.as_ref().and_then(|s| s.offer.as_ref()).is_some() =>
            {
                let version = snapshot
                    .as_ref()
                    .unwrap()
                    .offer
                    .as_ref()
                    .unwrap()
                    .version
                    .clone();
                dialog = dialog.action(
                    Button::new("native-update-download")
                        .label(tr("Download update"))
                        .small()
                        .primary()
                        .disabled(pending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            app_updates::request(
                                Action::Download(version.clone()),
                                this.backend.clone(),
                                cx,
                            )
                        })),
                );
            }
            _ => {
                dialog = dialog.action(
                    Button::new("native-update-recheck")
                        .label(tr("Check for updates"))
                        .small()
                        .outline()
                        .disabled(pending)
                        .on_click(cx.listener(|this, _, _, cx| {
                            app_updates::request(Action::Check, this.backend.clone(), cx)
                        })),
                );
            }
        }
        dialog
    }

    pub(super) fn render_install_confirmation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let valid = self.update_confirmation.as_ref()
            == app_updates::state(cx).confirmation().as_ref()
            && self.update_confirmation.is_some();
        surfaces::dialog("native-update-confirm", DialogWidth::Narrow, tr("Install and restart?"))
            .close_on_click_outside(cx.listener(|this, _, window, cx| this.close_native_update(window, cx)))
            .child(tr("The verified update will replace this app and restart all Wisp windows. Save edited files and finish unsent messages first. Active conversations, reviews, interpreters and jobs must finish before installation."))
            .child(tr("For a protected Applications folder, macOS may ask for administrator authorization. Wisp never receives your password. Canceling keeps the downloaded update ready to retry."))
            .children(self.update_confirmation.as_ref().map(|confirmed| div().child(format!("{} {}", tr("New version:"), confirmed.version))))
            .action(Button::new("native-install-cancel").label(tr("Cancel")).small().ghost()
                .on_click(cx.listener(|this, _, window, cx| this.close_native_update(window, cx))))
            .action(Button::new("native-install-confirm").label(tr("Install and restart")).small().primary().disabled(!valid)
                .on_click(cx.listener(|this, _, _, cx| {
                    let Some(confirmed) = this.update_confirmation.clone() else { return; };
                    let unsaved = this.update_unsaved(cx) || app_updates::other_windows_unsaved(cx.entity().entity_id(), cx);
                    let admitted = cx.global_mut::<Updates>().state.begin_install(&confirmed, unsaved);
                    this.layers.close(Layer::ConfirmInstallUpdate);
                    this.update_confirmation = None;
                    match admitted {
                        Ok(()) => app_updates::install(confirmed, this.backend.clone(), cx),
                        Err(error) => { cx.global_mut::<Updates>().state.error = Some(tr(error).into()); cx.refresh_windows(); }
                    }
                    cx.notify();
                })))
    }

    /// The working UI is absent while replacing the bundle. This surface is
    /// intentionally not dismissible; failures restore the original views.
    pub(super) fn render_update_installing(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let installation = app_updates::state(cx).installation.clone();
        let mut dialog = surfaces::dialog("native-update-installing", DialogWidth::Narrow,
            tr(match installation {
                Installation::Replacing => "Installing update…",
                Installation::AwaitingRestart => "Update installed",
                _ => "Restarting Wisp…",
            }))
            .child(tr("Keep Wisp open until installation finishes. Your projects remain in their data folder."));
        if let Some(backup) = app_updates::state(cx).retained_backup.clone() {
            dialog = dialog
                .child(tr("Some update files could not be removed. Copy the backup location before restarting if you want to clean them up later."))
                .child(div().text_sm().child(backup.clone()))
                .action(Button::new("native-update-copy-backup").label(tr("Copy backup location")).small().outline()
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(backup.clone()))));
        }
        if installation == Installation::AwaitingRestart {
            dialog =
                dialog.action(
                    Button::new("native-update-restart")
                        .label(tr("Restart Wisp"))
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            app_updates::restart(this.backend.clone(), cx)
                        })),
                );
        }
        if let Installation::RestartFailed(error) = installation {
            dialog = dialog
                .child(error_banner(&error, cx))
                .child(tr(
                    "The update is installed. Retry restarting, or quit and reopen Wisp manually.",
                ))
                .action(
                    Button::new("native-restart-quit")
                        .label(tr("Quit"))
                        .small()
                        .ghost()
                        .on_click(|_, _, cx| cx.quit()),
                )
                .action(
                    Button::new("native-restart-retry")
                        .label(tr("Retry restart"))
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            app_updates::restart(this.backend.clone(), cx)
                        })),
                );
        }
        dialog
    }
}
