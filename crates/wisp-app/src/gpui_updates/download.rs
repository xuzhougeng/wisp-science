//! One optional update download per host, independent of the window system
//! and HTTP implementation. Only verified metadata can start a package fetch.
use super::{
    verify_with_key, VerifiedPackage, VerifiedUpdate, FEED, MAX_MANIFEST_BYTES,
    MAX_SIGNATURE_BYTES, PUBLIC_KEY,
};
use anyhow::{ensure, Context, Result};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use wisp_dto::native_updates::{Offer, Phase, Snapshot};

/// Hosts implement bounded network reads; tests use in-memory replies.
/// Dropping this future must stop the request. Report the total bytes read.
#[async_trait::async_trait]
pub trait Source: Send + Sync + 'static {
    async fn fetch(
        &self,
        url: &str,
        limit: usize,
        progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Vec<u8>>;
}

struct State {
    view: Snapshot,
    candidate: Option<VerifiedUpdate>,
    package: Option<VerifiedPackage>,
    cancel: Option<watch::Sender<bool>>,
}

impl State {
    fn changed(&mut self) {
        self.view.revision += 1;
    }
    fn begin(&mut self, phase: Phase) -> Result<(u64, watch::Receiver<bool>)> {
        ensure!(
            !self.view.phase.busy(),
            "An update operation is already running"
        );
        self.view.operation += 1;
        self.view.phase = phase;
        self.view.error = None;
        self.view.received = 0;
        self.changed();
        let (sender, receiver) = watch::channel(false);
        self.cancel = Some(sender);
        Ok((self.view.operation, receiver))
    }
    fn failed(&mut self, error: anyhow::Error) {
        self.view.phase = Phase::Failed;
        self.view.error = Some(format!("{error:#}").chars().take(2000).collect());
        self.cancel = None;
        self.changed();
    }
}

/// Clones share state. The verified bytes stay in memory until successful
/// install or host exit; no persistent download cache is trusted.
#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<State>>,
    key: Arc<str>,
}

impl Updater {
    pub fn new(current: &str, target: Option<&str>) -> Self {
        Self::with_key(current, target, PUBLIC_KEY)
    }

    // Only this module's offline tests substitute the public trust anchor.
    fn with_key(current: &str, target: Option<&str>, key: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                view: Snapshot {
                    revision: 0,
                    operation: 0,
                    current: current.into(),
                    target: target.map(str::to_owned),
                    phase: Phase::Idle,
                    offer: None,
                    received: 0,
                    error: None,
                },
                candidate: None,
                package: None,
                cancel: None,
            })),
            key: key.into(),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().view.clone()
    }

    /// Checks authenticated metadata only. A package is fetched solely by
    /// `download`, after the user has seen and selected an exact version.
    pub fn check(&self, source: Arc<dyn Source>) -> Result<Snapshot> {
        let (operation, mut cancelled, initial) = {
            let mut state = self.state.lock().unwrap();
            ensure!(
                state.view.target.is_some(),
                "In-app updates are available on macOS only; open Releases for this platform"
            );
            // A check in another window observes the in-flight operation or
            // verified package instead of replacing it, as the legacy host does.
            if state.view.phase.busy()
                || matches!(state.view.phase, Phase::Ready | Phase::Installed)
            {
                return Ok(state.view.clone());
            }
            let (operation, cancelled) = state.begin(Phase::Checking)?;
            state.candidate = None;
            state.package = None;
            state.view.offer = None;
            (operation, cancelled, state.view.clone())
        };
        let this = self.clone();
        let returned = initial.clone();
        tokio::spawn(async move {
            let request = async {
                let manifest = source.fetch(FEED, MAX_MANIFEST_BYTES, &|_| {}).await?;
                // Keep these bounds even when a custom transport misbehaves.
                ensure!(
                    manifest.len() <= MAX_MANIFEST_BYTES,
                    "The update manifest is too large"
                );
                let signature = source
                    .fetch(&format!("{FEED}.sig"), MAX_SIGNATURE_BYTES, &|_| {})
                    .await?;
                let signature =
                    std::str::from_utf8(&signature).context("The update signature is not text")?;
                verify_with_key(
                    &manifest,
                    signature,
                    &initial.current,
                    initial.target.as_deref().unwrap(),
                    &this.key,
                )
            };
            let result = tokio::select! {
                biased;
                _ = cancelled.changed() => return,
                result = request => result,
            };
            let mut state = this.state.lock().unwrap();
            if state.view.operation != operation {
                return;
            }
            match result {
                Ok(candidate) => {
                    state.view.offer = candidate.as_ref().map(|next| Offer {
                        version: next.version().into(),
                        notes: next.notes().into(),
                        release_url: format!(
                            "https://github.com/xuzhougeng/wisp-science/releases/tag/v{}",
                            next.version()
                        ),
                        size: next.package().size,
                    });
                    state.view.phase = if candidate.is_some() {
                        Phase::Available
                    } else {
                        Phase::Current
                    };
                    state.candidate = candidate;
                    state.cancel = None;
                    state.changed();
                }
                Err(error) => state.failed(error),
            }
        });
        Ok(returned)
    }

    pub fn download(&self, version: &str, source: Arc<dyn Source>) -> Result<Snapshot> {
        let (operation, mut cancelled, candidate, initial) = {
            let mut state = self.state.lock().unwrap();
            ensure!(
                state.view.phase != Phase::Installed,
                "The update is installed; restart Wisp to continue"
            );
            let candidate = state
                .candidate
                .clone()
                .context("Check for an update before downloading")?;
            ensure!(
                candidate.version() == version,
                "The update changed; review the available version before downloading"
            );
            if state.view.phase == Phase::Ready {
                return Ok(state.view.clone());
            }
            let (operation, cancelled) = state.begin(Phase::Downloading)?;
            state.package = None;
            (operation, cancelled, candidate, state.view.clone())
        };
        let this = self.clone();
        tokio::spawn(async move {
            let progress = |received: u64| {
                let mut state = this.state.lock().unwrap();
                if state.view.operation == operation && state.view.phase == Phase::Downloading {
                    let received = received
                        .min(candidate.package().size)
                        .max(state.view.received);
                    if state.view.received != received {
                        state.view.received = received;
                        state.changed();
                    }
                }
            };
            let request = async {
                let bytes = source
                    .fetch(
                        &candidate.package().url,
                        candidate.package().size as usize,
                        &progress,
                    )
                    .await?;
                {
                    let mut state = this.state.lock().unwrap();
                    if state.view.operation != operation {
                        anyhow::bail!("The download was cancelled");
                    }
                    state.view.phase = Phase::Verifying;
                    state.changed();
                }
                // Hashing a large package cannot stall the host's async workers.
                let candidate = candidate.clone();
                tokio::task::spawn_blocking(move || candidate.verify_package(bytes)).await?
            };
            let result = tokio::select! {
                biased;
                _ = cancelled.changed() => return,
                result = request => result,
            };
            let mut state = this.state.lock().unwrap();
            if state.view.operation != operation {
                return;
            }
            match result {
                Ok(package) => {
                    state.view.received = package.bytes().len() as u64;
                    state.package = Some(package);
                    state.view.phase = Phase::Ready;
                    state.cancel = None;
                    state.changed();
                }
                Err(error) => state.failed(error),
            }
        });
        Ok(initial)
    }

    /// An old window cannot cancel an operation that began after its snapshot.
    pub fn cancel(&self, operation: u64) -> Result<Snapshot> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            state.view.operation == operation,
            "The update operation changed; refresh its progress first"
        );
        ensure!(
            state.view.phase != Phase::Installing,
            "Installation cannot be cancelled while the app bundle is being replaced"
        );
        if state.view.phase.busy() {
            if let Some(cancel) = state.cancel.take() {
                let _ = cancel.send(true);
            }
            state.view.operation += 1;
            state.view.phase = if state.candidate.is_some() {
                Phase::Available
            } else {
                Phase::Idle
            };
            state.view.received = 0;
            state.view.error = None;
            state.changed();
        }
        Ok(state.view.clone())
    }

    pub fn verified_package(&self) -> Option<VerifiedPackage> {
        self.state.lock().unwrap().package.clone()
    }

    /// A one-use reservation bound to the second confirmation's exact version
    /// and operation. The host must hold its activity gate until it finishes.
    pub fn begin_install(&self, version: &str, operation: u64) -> Result<Installation> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            state.view.phase == Phase::Ready && state.view.operation == operation,
            "Review the verified update again before installing"
        );
        let package = state
            .package
            .clone()
            .context("Download and verify the update before installing")?;
        ensure!(
            package.update().version() == version,
            "The update version changed; review it before installing"
        );
        state.view.operation += 1;
        state.view.phase = Phase::Installing;
        state.view.error = None;
        state.changed();
        Ok(Installation {
            updater: self.clone(),
            operation: state.view.operation,
            package,
            finished: false,
        })
    }
}

/// Dropping an abandoned reservation restores the verified package for retry.
/// Keep this inside a blocking install worker, not in its cancellable caller.
pub struct Installation {
    updater: Updater,
    operation: u64,
    package: VerifiedPackage,
    finished: bool,
}

impl Installation {
    pub fn package(&self) -> &VerifiedPackage {
        &self.package
    }
    pub fn finish(mut self, error: Option<String>) -> Snapshot {
        let mut state = self.updater.state.lock().unwrap();
        if state.view.operation == self.operation && state.view.phase == Phase::Installing {
            state.view.phase = if error.is_some() {
                Phase::Ready
            } else {
                Phase::Installed
            };
            state.view.error = error.map(|s| s.chars().take(2000).collect());
            if state.view.phase == Phase::Installed {
                state.package = None;
            }
            state.changed();
        }
        self.finished = true;
        state.view.clone()
    }
}

impl Drop for Installation {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut state = self.updater.state.lock().unwrap();
        if state.view.operation == self.operation && state.view.phase == Phase::Installing {
            state.view.phase = Phase::Ready;
            state.view.error = Some(
                "Installation was interrupted; the verified package is available to retry".into(),
            );
            state.changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;

    struct Pause {
        suffix: &'static str,
        started: Notify,
        release: Notify,
        dropped: AtomicUsize,
    }
    struct Flight<'a>(&'a AtomicUsize);
    impl Drop for Flight<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    struct Fake {
        bodies: Mutex<HashMap<String, Vec<u8>>>,
        requests: Mutex<Vec<(String, usize)>>,
        pause: Option<Pause>,
    }
    #[async_trait::async_trait]
    impl Source for Fake {
        async fn fetch(
            &self,
            url: &str,
            limit: usize,
            progress: &(dyn Fn(u64) + Send + Sync),
        ) -> Result<Vec<u8>> {
            self.requests.lock().unwrap().push((url.into(), limit));
            if let Some(pause) = self.pause.as_ref().filter(|p| url.ends_with(p.suffix)) {
                let _flight = Flight(&pause.dropped);
                progress(1);
                pause.started.notify_one();
                pause.release.notified().await;
            }
            let bytes = self
                .bodies
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .context("Offline simulated network failure")?;
            progress(bytes.len() as u64);
            Ok(bytes)
        }
    }

    fn setup(current: &str, pause: Option<&'static str>) -> (Updater, Arc<Fake>, String) {
        let manifest = include_bytes!("../../../../contracts/gpui-updates/manifest.json");
        let key = include_str!("../../../../contracts/gpui-updates/test.pub");
        let signature = include_str!("../../../../contracts/gpui-updates/manifest.test.sig");
        let feed: wisp_dto::native_updates::Manifest = serde_json::from_slice(manifest).unwrap();
        let url = feed.platforms["darwin-aarch64"].url.clone();
        let fake = Arc::new(Fake {
            bodies: Mutex::new(
                [
                    (FEED.into(), manifest.to_vec()),
                    (format!("{FEED}.sig"), signature.as_bytes().to_vec()),
                    (url.clone(), b"darwin-aarch64".to_vec()),
                ]
                .into(),
            ),
            requests: Default::default(),
            pause: pause.map(|suffix| Pause {
                suffix,
                started: Notify::new(),
                release: Notify::new(),
                dropped: AtomicUsize::new(0),
            }),
        });
        (
            Updater::with_key(current, Some("darwin-aarch64"), &key),
            fake,
            url,
        )
    }

    async fn settled(updater: &Updater) -> Snapshot {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let state = updater.snapshot();
                if !state.phase.busy() {
                    return state;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the offline operation must settle")
    }

    async fn started(fake: &Fake) {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            fake.pause.as_ref().unwrap().started.notified(),
        )
        .await
        .expect("the fake request must start");
    }

    #[tokio::test]
    async fn checking_never_downloads_and_verified_bytes_are_shared_across_windows() {
        let (updater, source, url) = setup("9.8.6", None);
        let other_window = updater.clone();
        assert_eq!(
            updater.check(source.clone()).unwrap().phase,
            Phase::Checking
        );
        let offered = settled(&other_window).await;
        assert_eq!(offered.phase, Phase::Available);
        assert_eq!(source.requests.lock().unwrap().len(), 2);
        assert!(updater.verified_package().is_none());
        assert_eq!(offered.offer.as_ref().unwrap().version, "9.8.7");
        assert_eq!(
            offered,
            serde_json::from_str::<Snapshot>(&serde_json::to_string(&offered).unwrap()).unwrap()
        );
        assert_eq!(
            updater.download("9.8.7", source.clone()).unwrap().phase,
            Phase::Downloading
        );
        let ready = settled(&other_window).await;
        assert_eq!(ready.phase, Phase::Ready);
        assert!(ready.revision > offered.revision);
        assert_eq!(ready.received, b"darwin-aarch64".len() as u64);
        assert_eq!(
            source.requests.lock().unwrap().last(),
            Some(&(url, b"darwin-aarch64".len()))
        );
        let package = other_window.verified_package().unwrap();
        assert_eq!(package.bytes(), b"darwin-aarch64");
        // Reopening/clicking from a second window doesn't fetch it again.
        assert_eq!(updater.download("9.8.7", source.clone()).unwrap(), ready);
        assert_eq!(source.requests.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn unsupported_and_current_builds_never_fetch_an_archive() {
        let (updater, source, _) = setup("9.8.7", None);
        let manual = Updater::new("9.8.6", None);
        assert!(manual.check(source.clone()).is_err());
        assert!(source.requests.lock().unwrap().is_empty());
        assert!(manual.download("9.8.7", source.clone()).is_err());
        updater.check(source.clone()).unwrap();
        let view = settled(&updater).await;
        assert_eq!(view.phase, Phase::Current);
        assert!(view.offer.is_none());
        assert!(updater.download("9.8.7", source.clone()).is_err());
        assert_eq!(source.requests.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn altered_or_missing_metadata_cannot_offer_or_download_a_package() {
        for failure in ["changed", "signature", "missing", "oversized"] {
            let (updater, source, _) = setup("9.8.6", None);
            {
                let mut bodies = source.bodies.lock().unwrap();
                match failure {
                    "changed" => {
                        bodies.get_mut(FEED).unwrap().push(b' ');
                    }
                    "signature" => {
                        bodies.insert(format!("{FEED}.sig"), b"invalid".to_vec());
                    }
                    "missing" => {
                        bodies.remove(FEED);
                    }
                    _ => {
                        bodies.insert(FEED.into(), vec![0; MAX_MANIFEST_BYTES + 1]);
                    }
                }
            }
            updater.check(source.clone()).unwrap();
            let view = settled(&updater).await;
            assert_eq!(view.phase, Phase::Failed, "{failure}");
            assert!(view.offer.is_none());
            assert!(view.error.is_some());
            assert!(updater.download("9.8.7", source.clone()).is_err());
            assert!(updater.verified_package().is_none());
            assert!(source
                .requests
                .lock()
                .unwrap()
                .iter()
                .all(|(url, _)| !url.ends_with(".zip")));
        }
    }

    #[tokio::test]
    async fn corrupt_or_interrupted_download_keeps_the_offer_for_an_explicit_retry() {
        for body in [
            Some(b"truncated".to_vec()),
            Some(b"wrong-content!".to_vec()),
            Some(vec![0; 15]),
            None,
        ] {
            let (updater, source, url) = setup("9.8.6", None);
            updater.check(source.clone()).unwrap();
            assert_eq!(settled(&updater).await.phase, Phase::Available);
            match body {
                Some(body) => {
                    source.bodies.lock().unwrap().insert(url.clone(), body);
                }
                None => {
                    source.bodies.lock().unwrap().remove(&url);
                }
            }
            updater.download("9.8.7", source.clone()).unwrap();
            let failed = settled(&updater).await;
            assert_eq!(failed.phase, Phase::Failed);
            assert_eq!(failed.offer.as_ref().unwrap().version, "9.8.7");
            assert!(updater.verified_package().is_none());
            source
                .bodies
                .lock()
                .unwrap()
                .insert(url, b"darwin-aarch64".to_vec());
            updater.download("9.8.7", source.clone()).unwrap();
            assert_eq!(settled(&updater).await.phase, Phase::Ready);
        }
    }

    #[tokio::test]
    async fn cancel_drops_the_transfer_and_an_old_window_cannot_cancel_its_replacement() {
        let (updater, source, _) = setup("9.8.6", Some(".zip"));
        updater.check(source.clone()).unwrap();
        assert_eq!(settled(&updater).await.phase, Phase::Available);
        let first = updater.download("9.8.7", source.clone()).unwrap();
        started(&source).await;
        let downloading = updater.snapshot();
        assert_eq!(downloading.phase, Phase::Downloading);
        assert_eq!(downloading.received, 1);
        assert!(downloading.revision > first.revision);
        assert_eq!(updater.check(source.clone()).unwrap(), downloading);
        assert!(updater.download("9.8.7", source.clone()).is_err());
        assert!(updater.download("9.8.8", source.clone()).is_err());
        assert_eq!(
            updater.cancel(first.operation).unwrap().phase,
            Phase::Available
        );
        // The transport future is actually dropped, not just hidden in the UI.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while source
                .pause
                .as_ref()
                .unwrap()
                .dropped
                .load(Ordering::SeqCst)
                == 0
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let next = updater.download("9.8.7", source.clone()).unwrap();
        started(&source).await;
        assert!(next.operation > first.operation);
        assert!(updater.cancel(first.operation).is_err());
        assert_eq!(updater.snapshot().phase, Phase::Downloading);
        source.pause.as_ref().unwrap().release.notify_one();
        assert_eq!(settled(&updater).await.phase, Phase::Ready);
        assert_eq!(updater.snapshot().operation, next.operation);
    }

    #[tokio::test]
    async fn cancelling_a_check_cannot_resurrect_an_offer_and_recheck_preserves_verified_bytes() {
        let (updater, source, _) = setup("9.8.6", Some("gpui-latest.json"));
        let first = updater.check(source.clone()).unwrap();
        started(&source).await;
        assert_eq!(
            updater.check(source.clone()).unwrap().operation,
            first.operation
        );
        let cancelled = updater.cancel(first.operation).unwrap();
        assert_eq!(cancelled.phase, Phase::Idle);
        source.pause.as_ref().unwrap().release.notify_one();
        tokio::task::yield_now().await;
        assert_eq!(updater.snapshot(), cancelled);
        assert!(updater.verified_package().is_none());
        let (_, good, _) = setup("9.8.6", None);
        updater.check(good.clone()).unwrap();
        assert_eq!(settled(&updater).await.phase, Phase::Available);
        updater.download("9.8.7", good.clone()).unwrap();
        assert_eq!(settled(&updater).await.phase, Phase::Ready);
        good.bodies.lock().unwrap().remove(FEED);
        let before = good.requests.lock().unwrap().len();
        assert_eq!(updater.check(good.clone()).unwrap().phase, Phase::Ready);
        assert_eq!(good.requests.lock().unwrap().len(), before);
        assert_eq!(
            updater.verified_package().unwrap().bytes(),
            b"darwin-aarch64"
        );
    }

    #[tokio::test]
    async fn installation_is_bound_to_confirmation_and_cannot_be_cancelled_or_replaced() {
        let (updater, source, _) = setup("9.8.6", None);
        assert!(updater.begin_install("9.8.7", 0).is_err());
        updater.check(source.clone()).unwrap();
        let available = settled(&updater).await;
        assert!(updater.begin_install("9.8.7", available.operation).is_err());
        updater.download("9.8.7", source.clone()).unwrap();
        let ready = settled(&updater).await;
        assert!(updater.begin_install("9.8.8", ready.operation).is_err());
        assert!(updater.begin_install("9.8.7", available.operation).is_err());
        let install = updater.begin_install("9.8.7", ready.operation).unwrap();
        let installing = updater.snapshot();
        assert_eq!(installing.phase, Phase::Installing);
        assert_eq!(updater.check(source.clone()).unwrap(), installing);
        assert!(updater.download("9.8.7", source.clone()).is_err());
        assert!(updater.cancel(installing.operation).is_err());
        assert!(updater
            .begin_install("9.8.7", installing.operation)
            .is_err());
        let retry = install.finish(Some("Fake install failed; old app restored".into()));
        assert_eq!(retry.phase, Phase::Ready);
        assert!(retry.error.is_some());
        assert_eq!(
            updater.verified_package().unwrap().bytes(),
            b"darwin-aarch64"
        );
        let abandoned = updater.begin_install("9.8.7", retry.operation).unwrap();
        drop(abandoned);
        let retry = updater.snapshot();
        assert_eq!(retry.phase, Phase::Ready);
        let installed = updater
            .begin_install("9.8.7", retry.operation)
            .unwrap()
            .finish(None);
        assert_eq!(installed.phase, Phase::Installed);
        assert!(updater.verified_package().is_none());
        assert!(updater.download("9.8.7", source.clone()).is_err());
        assert!(updater.begin_install("9.8.7", installed.operation).is_err());
        assert_eq!(updater.check(source).unwrap(), installed);
    }
}
