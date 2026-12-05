//! One native update operation across every window. Downloads outlive their
//! dialog; installation is admitted on the UI thread before the host gate.
use gpui::{App, Entity, Global, WeakEntity};
use wisp_dto::native_updates::{Installed, Phase, Snapshot};

use crate::{
    backend::{Backend, receive},
    i18n::tr,
    workspace::Workspace,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub version: String,
    pub operation: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Installation {
    #[default]
    None,
    Replacing,
    AwaitingRestart,
    Restarting,
    RestartFailed(String),
}

impl Installation {
    fn may_quit(&self) -> bool {
        matches!(
            self,
            Self::None | Self::AwaitingRestart | Self::RestartFailed(_)
        )
    }
}

#[derive(Default)]
pub struct State {
    pub snapshot: Option<Snapshot>,
    pub error: Option<String>,
    pub pending: bool,
    pub installation: Installation,
    pub retained_backup: Option<String>,
    pub dismissed: Option<String>,
}

impl State {
    pub fn accept(&mut self, snapshot: Snapshot) {
        if self
            .snapshot
            .as_ref()
            .is_none_or(|old| snapshot.revision >= old.revision)
        {
            self.snapshot = Some(snapshot);
        }
    }

    pub fn confirmation(&self) -> Option<Confirmation> {
        let snapshot = self.snapshot.as_ref()?;
        let version = snapshot.offer.as_ref()?.version.clone();
        (snapshot.phase == Phase::Ready && !self.pending && !self.frozen()).then(|| Confirmation {
            version,
            operation: snapshot.operation,
        })
    }

    pub fn frozen(&self) -> bool {
        self.installation != Installation::None
    }

    /// The confirmation is tied to exactly the download the user saw.
    pub fn begin_install(
        &mut self,
        confirmed: &Confirmation,
        unsaved: bool,
    ) -> Result<(), &'static str> {
        if self.confirmation().as_ref() != Some(confirmed) {
            return Err("The update changed. Review the download before installing.");
        }
        if unsaved {
            return Err(
                "Save or discard edited files and finish unsent messages in every window before installing.",
            );
        }
        self.error = None;
        self.retained_backup = None;
        self.installation = Installation::Replacing;
        Ok(())
    }

    /// Pause before restarting when cleanup needs attention, so its location
    /// can be read and copied while all working windows remain frozen.
    fn installed(&mut self, installed: Installed) -> bool {
        self.accept(installed.progress);
        self.retained_backup = installed.retained_backup;
        let automatic = self.retained_backup.is_none();
        self.installation = if automatic {
            Installation::Restarting
        } else {
            Installation::AwaitingRestart
        };
        automatic
    }

    pub fn note(&self) -> String {
        let Some(snapshot) = &self.snapshot else {
            return tr("Check for a signed GPUI update.").into();
        };
        let message = match snapshot.phase {
            Phase::Idle => "Check for a signed GPUI update.",
            Phase::Checking => "Checking for updates…",
            Phase::Current => "You have the latest version.",
            Phase::Available => "Update available",
            Phase::Downloading => "Downloading update…",
            Phase::Verifying => "Verifying the downloaded update…",
            Phase::Ready => "Update ready to install",
            Phase::Installing => "Installing update…",
            Phase::Installed => "Update installed",
            Phase::Failed => "Update failed",
        };
        if let Some(offer) = &snapshot.offer {
            if snapshot.phase == Phase::Downloading {
                return format!(
                    "{} {:.1} / {:.1} MiB",
                    tr(message),
                    snapshot.received as f64 / 1048576.,
                    offer.size as f64 / 1048576.
                );
            }
            return format!("{} · {}", tr(message), offer.version);
        }
        tr(message).into()
    }
}

#[derive(Default)]
pub struct Updates {
    pub state: State,
    windows: Vec<WeakEntity<Workspace>>,
    polling: bool,
}
impl Global for Updates {}

pub fn register(workspace: &Entity<Workspace>, cx: &mut App) {
    if cx.try_global::<Updates>().is_none() {
        cx.set_global(Updates::default());
    }
    let updates = cx.global_mut::<Updates>();
    updates.windows.retain(|window| window.upgrade().is_some());
    updates.windows.push(workspace.downgrade());
}

pub fn state(cx: &App) -> &State {
    &cx.global::<Updates>().state
}
pub fn frozen(cx: &App) -> bool {
    cx.try_global::<Updates>()
        .is_some_and(|updates| updates.state.frozen())
}
pub fn may_quit(cx: &App) -> bool {
    cx.try_global::<Updates>()
        .is_none_or(|updates| updates.state.installation.may_quit())
}

pub fn other_windows_unsaved(current: gpui::EntityId, cx: &App) -> bool {
    cx.global::<Updates>()
        .windows
        .iter()
        .filter(|window| window.entity_id() != current)
        .filter_map(WeakEntity::upgrade)
        .any(|window| window.read(cx).update_unsaved(cx))
}

pub enum Action {
    Check,
    Download(String),
    Cancel(u64),
}

pub fn request(action: Action, backend: Backend, cx: &mut App) {
    let updates = cx.global_mut::<Updates>();
    if updates.state.pending || updates.state.frozen() {
        return;
    }
    updates.state.pending = true;
    updates.state.error = None;
    let reply = match action {
        Action::Check => backend.native_update_check(),
        Action::Download(version) => backend.native_update_download(version),
        Action::Cancel(operation) => backend.native_update_cancel(operation),
    };
    cx.spawn(async move |cx| {
        let result = receive(reply).await;
        let _ = cx.update(|cx| {
            let updates = cx.global_mut::<Updates>();
            updates.state.pending = false;
            match result {
                Ok(snapshot) => updates.state.accept(snapshot),
                Err(error) => updates.state.error = Some(error),
            }
            poll(backend, cx);
            cx.refresh_windows();
        });
    })
    .detach();
    cx.refresh_windows();
}

fn poll(backend: Backend, cx: &mut App) {
    let updates = cx.global_mut::<Updates>();
    if updates.polling
        || !updates
            .state
            .snapshot
            .as_ref()
            .is_some_and(|s| s.phase.busy())
    {
        return;
    }
    updates.polling = true;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let result = receive(backend.native_update_progress()).await;
            let keep_polling = cx
                .update(|cx| {
                    let updates = cx.global_mut::<Updates>();
                    let busy = match result {
                        Ok(snapshot) => {
                            updates.state.accept(snapshot);
                            updates
                                .state
                                .snapshot
                                .as_ref()
                                .is_some_and(|s| s.phase.busy())
                        }
                        Err(error) => {
                            updates.state.error = Some(error);
                            false
                        }
                    };
                    updates.polling = busy;
                    cx.refresh_windows();
                    busy
                })
                .unwrap_or(false);
            if !keep_polling {
                break;
            }
        }
    })
    .detach();
}

/// The caller has synchronously checked every window and frozen the UI.
/// An app-owned future survives closing the initiating dialog or window.
pub fn install(confirmed: Confirmation, backend: Backend, cx: &mut App) {
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        // Let the frozen views remove editor/IME handlers before file replacement.
        let _ = cx.update(|cx| {
            for handle in cx.windows() {
                let _ = handle.update(cx, |_, window, cx| {
                    window.blur();
                    window.refresh();
                    // Inactive windows also lose the old platform input handler
                    // now, before they can receive an IME commit or a click.
                    window.draw(cx).clear();
                });
            }
        });
        let result =
            receive(backend.native_update_install(confirmed.version, confirmed.operation)).await;
        let _ = cx.update(|cx| {
            let updates = cx.global_mut::<Updates>();
            match result {
                Ok(installed) => {
                    if updates.state.installed(installed) {
                        restart(backend, cx);
                    }
                }
                Err(error) => {
                    updates.state.installation = Installation::None;
                    updates.state.error = Some(error);
                    // Failed replacement leaves the verified bytes ready for retry.
                    request_progress(backend, cx);
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn request_progress(backend: Backend, cx: &mut App) {
    cx.spawn(async move |cx| {
        if let Ok(snapshot) = receive(backend.native_update_progress()).await {
            let _ = cx.update(|cx| {
                cx.global_mut::<Updates>().state.accept(snapshot);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

pub fn restart(backend: Backend, cx: &mut App) {
    cx.global_mut::<Updates>().state.installation = Installation::Restarting;
    cx.spawn(async move |cx| {
        let result = receive(backend.native_update_restart()).await;
        let _ = cx.update(|cx| match result {
            Ok(()) => cx.quit(), // Runs the bounded host shutdown hook.
            Err(error) => {
                cx.global_mut::<Updates>().state.installation = Installation::RestartFailed(error);
                cx.refresh_windows();
            }
        });
    })
    .detach();
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ready() -> State {
        State {
            snapshot: Some(Snapshot {
                revision: 4,
                operation: 2,
                current: "1.0.0".into(),
                target: Some("darwin-aarch64".into()),
                phase: Phase::Ready,
                offer: Some(wisp_dto::native_updates::Offer {
                    version: "2.0.0".into(),
                    notes: String::new(),
                    release_url: String::new(),
                    size: 1024,
                }),
                received: 1024,
                error: None,
            }),
            ..Default::default()
        }
    }
    #[test]
    fn delayed_progress_cannot_restore_an_old_download_or_confirmation() {
        let mut state = ready();
        let old = state.confirmation().unwrap();
        let mut next = state.snapshot.clone().unwrap();
        next.revision += 1;
        next.operation += 1;
        let stale = state.snapshot.clone().unwrap();
        state.accept(next);
        state.accept(stale);
        assert!(state.begin_install(&old, false).is_err());
        assert!(!state.frozen());
    }
    #[test]
    fn unsaved_other_windows_and_pending_requests_refuse_installation() {
        let mut state = ready();
        let confirmed = state.confirmation().unwrap();
        assert!(
            state
                .begin_install(&confirmed, true)
                .unwrap_err()
                .contains("every window")
        );
        assert!(!state.frozen());
        state.pending = true;
        assert!(state.begin_install(&confirmed, false).is_err());
        state.pending = false;
        state.begin_install(&confirmed, false).unwrap();
        assert!(state.frozen());
        assert!(state.begin_install(&confirmed, false).is_err());
    }
    #[test]
    fn only_ready_verified_downloads_offer_install_confirmation() {
        let mut state = ready();
        for phase in [
            Phase::Idle,
            Phase::Checking,
            Phase::Available,
            Phase::Downloading,
            Phase::Verifying,
            Phase::Installing,
            Phase::Installed,
            Phase::Failed,
        ] {
            state.snapshot.as_mut().unwrap().phase = phase;
            assert!(state.confirmation().is_none(), "{phase:?}");
        }
        state.snapshot.as_mut().unwrap().phase = Phase::Ready;
        assert!(state.confirmation().is_some());
        state.installation = Installation::RestartFailed("retry".into());
        assert!(state.frozen());
        assert!(state.confirmation().is_none());
    }

    #[test]
    fn retained_backup_waits_for_acknowledgment_before_restart_and_stays_on_failure() {
        for backup in [
            None,
            Some("/private/var/tmp/Wisp's update/previous.app".to_owned()),
        ] {
            let mut state = ready();
            state
                .begin_install(&state.confirmation().unwrap(), false)
                .unwrap();
            let mut progress = state.snapshot.clone().unwrap();
            progress.revision += 1;
            progress.phase = Phase::Installed;
            let automatic = state.installed(Installed {
                progress,
                bundle: "/Applications/Wisp.app".into(),
                retained_backup: backup.clone(),
            });
            assert_eq!(automatic, backup.is_none());
            assert!(state.frozen());
            assert!(state.confirmation().is_none());
            assert_eq!(state.installation.may_quit(), backup.is_some());
            assert_eq!(state.retained_backup, backup);
            if backup.is_some() {
                assert_eq!(state.installation, Installation::AwaitingRestart);
                state.installation = Installation::Restarting;
                assert!(!state.installation.may_quit());
                state.installation = Installation::RestartFailed("could not relaunch".into());
                assert!(state.installation.may_quit());
                assert_eq!(state.retained_backup, backup);
            }
        }
    }
}
