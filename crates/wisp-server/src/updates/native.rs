//! Local-only transport for the independently signed GPUI update feed.
//! It shares no updater endpoint or runtime with the legacy desktop shell.
use anyhow::{ensure, Context, Result};
use std::{sync::Arc, time::Duration};
use wisp_app::gpui_updates::{download::Source, MAX_MANIFEST_BYTES};
use wisp_dto::native_updates::Snapshot;

/// Manual reviews and interpreter requests have no agent turn to mark busy. Register under admission
/// and release on success, error or cancellation without holding admission
/// through a network request (ordinary app shutdown must stay bounded).
pub(crate) struct DesktopWork(crate::Server);
impl Drop for DesktopWork {
    fn drop(&mut self) {
        self.0
             .0
            .desktop_work
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct NativeCommands;
impl wisp_app::gpui_updates::install::Commands for NativeCommands {
    fn run(&self, program: &str, args: &[std::ffi::OsString]) -> Result<String> {
        ensure!(
            cfg!(target_os = "macos"),
            "Native bundle installation is available on macOS only"
        );
        let output = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .with_context(|| format!("Could not start {program}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        ensure!(
            output.status.success(),
            "{program} failed: {}",
            text.chars().take(2000).collect::<String>()
        );
        Ok(text)
    }
}

struct Http(reqwest::Client);

impl Http {
    fn new() -> Result<Arc<dyn Source>> {
        Ok(Arc::new(Self(
            reqwest::Client::builder()
                .https_only(true)
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::limited(5))
                .user_agent("wisp-science-gpui-updater")
                .build()?,
        )))
    }
}

/// Check limits before extending the allocation, even without Content-Length.
struct Body {
    bytes: Vec<u8>,
    limit: usize,
}

impl Body {
    fn new(length: Option<u64>, limit: usize) -> Result<Self> {
        ensure!(
            length.is_none_or(|n| n <= limit as u64),
            "The update response is too large"
        );
        Ok(Self {
            bytes: Vec::new(),
            limit,
        })
    }

    fn push(&mut self, chunk: &[u8]) -> Result<u64> {
        ensure!(
            chunk.len() <= self.limit - self.bytes.len(),
            "The update response is too large"
        );
        self.bytes.extend_from_slice(chunk);
        Ok(self.bytes.len() as u64)
    }
}

#[async_trait::async_trait]
impl Source for Http {
    async fn fetch(
        &self,
        url: &str,
        limit: usize,
        progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Vec<u8>> {
        let mut response = self
            .0
            .get(url)
            .timeout(Duration::from_secs(if limit <= MAX_MANIFEST_BYTES {
                30
            } else {
                15 * 60
            }))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            // A redirect may contain short-lived CDN tokens: never put them
            // into a window or log when explaining an HTTP failure.
            .map_err(reqwest::Error::without_url)
            .context("Could not download the native update from GitHub")?;
        let mut body = Body::new(response.content_length(), limit)?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)
            .context("The update download was interrupted")?
        {
            progress(body.push(&chunk)?);
        }
        Ok(body.bytes)
    }
}

impl crate::Server {
    pub(crate) async fn track_desktop_work(&self) -> Result<DesktopWork> {
        let _admission = self.0.admission.read().await;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Host is shutting down"
        );
        self.0
            .desktop_work
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(DesktopWork(self.clone()))
    }

    /// Refuse instead of silently waiting for a long task to finish. Keep
    /// this guard through replacement so a scheduler cannot start a new turn.
    pub(crate) async fn update_install_gate(
        &self,
    ) -> Result<tokio::sync::RwLockWriteGuard<'_, ()>> {
        let guard = self
            .0
            .admission
            .try_write()
            .context("Wait for current work to finish before installing the update")?;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Host is shutting down"
        );
        let sessions: Vec<_> = self.0.sessions.lock().unwrap().values().cloned().collect();
        let active = sessions.iter().any(|session| {
            let live_busy = {
                let live = session.live.lock().unwrap();
                live.running
                    || live.timer_open
                    || live.reviewing
                    || live.suggesting
                    || live.proposing
                    || !live.approvals.is_empty()
                    || !live.questions.is_empty()
            };
            let runtime_busy = session
                .runtime
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|manager| {
                    manager.list().iter().any(|runtime| {
                        matches!(
                            runtime.status,
                            wisp_runtime::RuntimeStatus::Starting
                                | wisp_runtime::RuntimeStatus::Busy
                                | wisp_runtime::RuntimeStatus::Stopping
                        )
                    })
                });
            live_busy || runtime_busy
        });
        ensure!(
            !active
                && self
                    .0
                    .desktop_work
                    .load(std::sync::atomic::Ordering::SeqCst)
                    == 0,
            "Wait for every turn, approval and review to finish before installing the update"
        );
        ensure!(
            self.0.store.list_active_runs().await?.is_empty(),
            "Wait for every Run Manager job to finish before installing the update"
        );
        ensure!(
            !crate::toolchain::is_running(&self.0.toolchain),
            "Wait for the tool installation to finish before updating Wisp"
        );
        Ok(guard)
    }

    /// Called after the native window's second confirmation and all-window
    /// unsaved-editor check. A completed replacement seals turn admission.
    pub async fn gpui_update_install(
        &self,
        version: &str,
        operation: u64,
    ) -> Result<wisp_dto::native_updates::Installed> {
        ensure!(
            cfg!(target_os = "macos"),
            "In-app installation is available on macOS only"
        );
        let _admission = self.update_install_gate().await?;
        let executable = std::env::current_exe()?;
        let install = self.0.updates.begin_install(version, operation)?;
        let (result, progress) = tokio::task::spawn_blocking(move || {
            let result = wisp_app::gpui_updates::install::install(
                install.package(),
                &executable,
                &NativeCommands,
            );
            let progress = install.finish(result.as_ref().err().map(|e| format!("{e:#}")));
            (result, progress)
        })
        .await?;
        let installed = result?;
        *self.0.update_restart.lock().unwrap() = Some((installed.bundle.clone(), false));
        self.0
            .shutting_down
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(wisp_dto::native_updates::Installed {
            progress,
            bundle: installed.bundle.to_string_lossy().into_owned(),
            retained_backup: installed
                .retained_backup
                .map(|path| path.to_string_lossy().into_owned()),
        })
    }

    /// Arm a detached relaunch at the original bundle path, then the GUI
    /// performs its normal bounded shutdown and quits. GPUI's macOS restart
    /// ignores set_restart_path and may discover a renamed backup instead.
    pub fn gpui_update_prepare_restart(&self) -> Result<()> {
        let mut restart = self.0.update_restart.lock().unwrap();
        let (bundle, armed) = restart
            .as_mut()
            .context("Install the verified update before restarting")?;
        if *armed {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::CommandExt;
            std::process::Command::new("/bin/sh")
                .args(restart_args(std::process::id(), bundle.as_path()))
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                .process_group(0).spawn().context("The update is installed, but relaunch could not be scheduled; quit and reopen Wisp")?;
            *armed = true;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bundle;
            anyhow::bail!("In-app restart is available on macOS only")
        }
    }
    /// Native desktop API only; never added to the remote command allowlist.
    pub async fn gpui_update_check(&self) -> Result<Snapshot> {
        let _admission = self.0.admission.read().await;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Host is shutting down"
        );
        self.0.updates.check(Http::new()?)
    }

    pub async fn gpui_update_download(&self, version: &str) -> Result<Snapshot> {
        let _admission = self.0.admission.read().await;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Host is shutting down"
        );
        self.0.updates.download(version, Http::new()?)
    }

    pub fn gpui_update_progress(&self) -> Snapshot {
        self.0.updates.snapshot()
    }

    pub fn gpui_update_cancel(&self, operation: u64) -> Result<Snapshot> {
        self.0.updates.cancel(operation)
    }
}

#[cfg(any(target_os = "macos", test))]
fn restart_args(pid: u32, bundle: &std::path::Path) -> Vec<std::ffi::OsString> {
    // Paths are positional arguments, never inserted into shell source.
    vec![
        "-c".into(),
        "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 0.1; done; /usr/bin/open \"$2\""
            .into(),
        "wisp-gpui-restart".into(),
        pid.to_string().into(),
        bundle.into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_update_download_bounds_apply_with_or_without_an_honest_length_header() {
        assert!(Body::new(Some(u64::MAX), 4).is_err());
        for length in [None, Some(0), Some(3), Some(4)] {
            let mut body = Body::new(length, 4).unwrap();
            assert_eq!(body.push(b"ab").unwrap(), 2);
            assert_eq!(body.push(b"cd").unwrap(), 4);
            assert!(body.push(b"e").is_err());
            assert_eq!(body.bytes, b"abcd");
        }
    }

    #[test]
    fn native_updater_operations_are_never_exposed_to_remote_clients() {
        for command in [
            "gpui_update_check",
            "gpui_update_download",
            "gpui_update_progress",
            "gpui_update_cancel",
            "gpui_update_install",
            "gpui_update_prepare_restart",
        ] {
            assert!(!crate::COMMANDS.contains(&command));
        }
    }

    #[test]
    fn native_update_restart_uses_the_recorded_bundle_as_one_argument() {
        let path = std::path::Path::new("/Applications/Wisp's $(touch nope) 应用.app");
        let arguments = restart_args(12345, path);
        assert_eq!(arguments.len(), 5);
        assert_eq!(arguments[3], "12345");
        assert_eq!(arguments[4], path);
        let script = arguments[1].to_str().unwrap();
        assert!(!script.contains(path.to_str().unwrap()));
        assert!(script.contains("/usr/bin/open \"$2\""));
        assert!(script.contains("/bin/kill -0 \"$1\""));
    }
}
