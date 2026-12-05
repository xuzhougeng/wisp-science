//! Native rich documents and shares with explicitly scoped, bounded images.
#[path = "native_document_http.rs"]
pub(crate) mod http_images;
use anyhow::{ensure, Context, Result};
use std::{
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use wisp_dto::notebook_preview::{DocumentFormat, DocumentSource, Part};

/// URL decoding happens in wisp-app. Resolve the resulting relative path
/// against the opened document, preserving POSIX SSH paths on Windows too.
fn resource_path(document: &str, relative: &str, remote: bool) -> Result<String> {
    ensure!(
        !document.contains('\\') && !document.chars().any(char::is_control),
        "Invalid document path"
    );
    let prefix = if remote && document.starts_with('/') {
        "/"
    } else if remote && document.starts_with("~/") {
        "~/"
    } else {
        ""
    };
    ensure!(
        remote || !document.starts_with('/') && !document.contains(':'),
        "Use a project-relative document path"
    );
    let document = document.strip_prefix(prefix).unwrap_or(document);
    let parent = document
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .unwrap_or("");
    let mut parts = Vec::new();
    for part in parent.split('/').chain(relative.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                ensure!(
                    parts.pop().is_some(),
                    "Image path leaves the document workspace"
                );
            }
            part => {
                ensure!(
                    !part.eq_ignore_ascii_case(".git") && !part.eq_ignore_ascii_case(".wisp"),
                    "Internal project metadata is not a preview resource"
                );
                parts.push(part);
            }
        }
    }
    ensure!(!parts.is_empty(), "Image path is empty");
    Ok(format!("{prefix}{}", parts.join("/")))
}

fn read_local(path: &Path, cap: u64, read_bytes: &mut u64) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= cap,
        "Image exceeds the preview byte limit"
    );
    let mut bytes = Vec::new();
    let result = file.take(cap + 1).read_to_end(&mut bytes);
    *read_bytes += bytes.len() as u64;
    result?;
    ensure!(
        bytes.len() as u64 <= cap,
        "Image grew beyond the preview byte limit"
    );
    Ok(bytes)
}

/// Absolute spellings still name a file owned by the captured local project.
/// Canonical containment handles symlinks and Windows extended-path prefixes;
/// the regular project resolver also rejects canonical metadata destinations.
async fn absolute_project_image(root: &Path, path: &str) -> Result<std::path::PathBuf> {
    ensure!(
        Path::new(path).is_absolute(),
        "Image is not an absolute path on this platform"
    );
    let root = tokio::fs::canonicalize(root).await?;
    let path = tokio::fs::canonicalize(path).await?;
    let relative = path
        .strip_prefix(&root)
        .context("Image leaves the document project")?;
    let relative = relative
        .to_str()
        .context("Image path is not UTF-8")?
        .replace('\\', "/");
    crate::files::resolve(&root, &relative).await
}

/// The shared head protocol keeps bytes binary and bounds the read even if a
/// file grows. Refuse any head that is not the complete listed file.
fn read_remote(
    context: &wisp_store::ExecutionContext,
    path: &str,
    cap: u64,
    runner: &mut dyn wisp_runs::remote_file::RemoteRunner,
    read_bytes: &mut u64,
) -> Result<Vec<u8>> {
    use wisp_runs::remote_file::*;
    let command =
        build_remote_text_file_command(context, path, cap + 1).map_err(anyhow::Error::msg)?;
    let output = run_remote_command(context, &command, runner).map_err(anyhow::Error::msg)?;
    *read_bytes += output.stdout.len() as u64;
    ensure!(
        output.status == 0,
        "{}",
        remote_command_failed(context, &output)
    );
    let (bytes, total) = parse_remote_text_payload(&output.stdout).map_err(anyhow::Error::msg)?;
    ensure!(
        total <= cap && bytes.len() as u64 == total,
        "Image is incomplete or exceeds the preview byte limit"
    );
    Ok(bytes)
}

/// Restrict a preview's automatic SSH reads to twenty seconds per request.
/// The shared script/protocol and authentication environment remain unchanged.
struct ImageRunner {
    runtime: tokio::runtime::Handle,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
}
impl wisp_runs::remote_file::RemoteRunner for ImageRunner {
    fn run(
        &mut self,
        command: &wisp_runs::remote_file::RemoteCommand,
    ) -> std::result::Result<wisp_runs::remote_file::RemoteOutput, String> {
        let result = self.runtime.block_on(async {
            let mut process = tokio::process::Command::new(&command.program);
            process
                .args(&command.args)
                .envs(command.envs.iter().cloned())
                .kill_on_drop(true);
            wisp_tools::process::hide_console_async(&mut process);
            let timeout = self
                .deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(20));
            let cancelled = async {
                while !self.cancelled.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            };
            let output = tokio::select! {
                _ = cancelled => return Err("Preview closed".to_owned()),
                result = tokio::time::timeout(timeout, process.output()) => result
                    .map_err(|_| "Image read timed out".to_owned())?
                    .map_err(|error| error.to_string())?,
            };
            Ok(wisp_runs::remote_file::RemoteOutput {
                status: output.status.code().unwrap_or(-1),
                stdout: output.stdout,
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        });
        wisp_runs::ssh_hosts::cleanup_password_auth_env(&command.envs);
        result
    }
}

/// One immutable resource owner and bounded reader, shared by preview and
/// export preparation. A later UI selection cannot retarget these reads.
struct Resources {
    source: DocumentSource,
    root: Option<String>,
    host: crate::Server,
    runtime: tokio::runtime::Handle,
    runner: ImageRunner,
    read_bytes: u64,
    http: Option<Box<dyn http_images::Transport>>,
}
impl Resources {
    fn new(
        source: DocumentSource,
        root: Option<String>,
        host: crate::Server,
        runtime: tokio::runtime::Handle,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        let runner = ImageRunner {
            runtime: runtime.clone(),
            cancelled,
            deadline: Instant::now() + Duration::from_secs(30),
        };
        Self {
            source,
            root,
            host,
            runtime,
            runner,
            read_bytes: 0,
            http: None,
        }
    }
    fn remaining(&self, cap: u64) -> Result<u64> {
        ensure!(
            !self.runner.cancelled.load(Ordering::Relaxed),
            "Preview closed"
        );
        ensure!(
            Instant::now() < self.runner.deadline,
            "Image preview time limit reached"
        );
        let cap =
            cap.min(wisp_dto::notebook_preview::MAX_SOURCE_BYTES.saturating_sub(self.read_bytes));
        ensure!(cap > 0, "Image preview byte limit reached");
        Ok(cap)
    }
    fn read(&mut self, relative: &str, cap: u64) -> Result<Vec<u8>> {
        let cap = self.remaining(cap)?;
        match &self.source {
            DocumentSource::Project { path, .. } => {
                let requested = resource_path(path, relative, false)?;
                let root = Path::new(self.root.as_ref().context("Missing project root")?);
                let real = self
                    .runtime
                    .block_on(crate::files::resolve(root, &requested))?;
                read_local(&real, cap, &mut self.read_bytes)
            }
            DocumentSource::Ssh { alias, path } => {
                let requested = resource_path(path, relative, true)?;
                let context = self
                    .runtime
                    .block_on(self.host.host_to_read(alias, &requested))?;
                read_remote(
                    &context,
                    &requested,
                    cap,
                    &mut self.runner,
                    &mut self.read_bytes,
                )
            }
        }
    }

    fn read_share(
        &mut self,
        source: &wisp_app::notebook::ShareImageSource,
        cap: u64,
    ) -> Result<Vec<u8>> {
        use wisp_app::notebook::ShareImageSource;
        let cap = self.remaining(cap)?;
        match source {
            ShareImageSource::Relative(path) => self.read(path, cap),
            ShareImageSource::Absolute(path) => self.read_absolute(path, cap),
            ShareImageSource::Ssh { alias, path } => {
                let context = self.runtime.block_on(self.host.host_to_read(alias, path))?;
                read_remote(&context, path, cap, &mut self.runner, &mut self.read_bytes)
            }
            ShareImageSource::Http(url) => self.read_http(url, cap),
        }
    }

    fn read_http(&mut self, url: &str, cap: u64) -> Result<Vec<u8>> {
        let cap = self.remaining(cap)?;
        if self.http.is_none() {
            self.http = Some(self.runtime.block_on(async {
                let routes = crate::network::load(&self.host.0.store).await;
                http_images::transport(&routes.mcp_proxy_url)
            })?);
        }
        self.runtime.block_on(http_images::read(
            self.http.as_mut().unwrap().as_mut(),
            url,
            cap,
            &mut self.read_bytes,
            &self.runner.cancelled,
            self.runner.deadline,
        ))
    }

    fn read_absolute(&mut self, path: &str, cap: u64) -> Result<Vec<u8>> {
        let cap = self.remaining(cap)?;
        match &self.source {
            DocumentSource::Project { .. } => {
                let root = Path::new(
                    self.root
                        .as_ref()
                        .context("Missing document project root")?,
                );
                let path = self.runtime.block_on(absolute_project_image(root, path))?;
                read_local(&path, cap, &mut self.read_bytes)
            }
            DocumentSource::Ssh { alias, .. } => {
                // A file: URL in remote markup still belongs to that remote
                // document. Never reinterpret a Windows path on the desktop.
                ensure!(
                    path.starts_with('/'),
                    "SSH image needs an absolute POSIX path"
                );
                let context = self.runtime.block_on(self.host.host_to_read(alias, path))?;
                read_remote(&context, path, cap, &mut self.runner, &mut self.read_bytes)
            }
        }
    }
}

impl crate::Server {
    pub async fn rich_file_preview(&self, project: &str, path: &str) -> Result<Vec<Part>> {
        ensure!(
            wisp_app::document_preview::is_supported(path),
            "Unsupported document format."
        );
        let root = self.project_root(project).await?;
        let real = crate::files::resolve(Path::new(&root), path).await?;
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(real)?;
            let metadata = file.metadata()?;
            ensure!(
                metadata.is_file()
                    && metadata.len() <= wisp_dto::notebook_preview::MAX_SOURCE_BYTES,
                "Document exceeds the 32 MiB preview limit."
            );
            let mut bytes = Vec::new();
            file.take(wisp_dto::notebook_preview::MAX_SOURCE_BYTES + 1)
                .read_to_end(&mut bytes)?;
            wisp_app::document_preview::read(&path, &bytes)
        })
        .await?
    }

    pub async fn workbook_preview(
        &self,
        project: &str,
        path: &str,
    ) -> Result<wisp_dto::workbook_preview::Workbook> {
        ensure!(
            wisp_app::workbook::is_workbook(path),
            "Unsupported workbook format."
        );
        let root = self.project_root(project).await?;
        let real = crate::files::resolve(Path::new(&root), path).await?;
        tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(real)?;
            let metadata = file.metadata()?;
            ensure!(
                metadata.is_file()
                    && metadata.len() <= wisp_dto::workbook_preview::MAX_SOURCE_BYTES,
                "Workbook exceeds the 32 MiB preview limit."
            );
            let mut bytes = Vec::new();
            file.take(wisp_dto::workbook_preview::MAX_SOURCE_BYTES + 1)
                .read_to_end(&mut bytes)?;
            wisp_app::workbook::read(&bytes)
        })
        .await?
    }

    /// Prepare a share against its captured project and explicitly named saved
    /// SSH hosts. Only supplied, already redacted rows are inspected; no history
    /// is reread and later selection changes cannot redirect resource reads.
    pub async fn prepare_share_content(
        &self,
        project: &str,
        rows: Vec<wisp_dto::native_conversations::ShareRow>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<wisp_dto::native_conversations::PreparedShare> {
        self.prepare_share_with_http(project, rows, cancelled, None)
            .await
    }

    pub(crate) async fn prepare_share_with_http(
        &self,
        project: &str,
        rows: Vec<wisp_dto::native_conversations::ShareRow>,
        cancelled: Arc<AtomicBool>,
        http: Option<Box<dyn http_images::Transport>>,
    ) -> Result<wisp_dto::native_conversations::PreparedShare> {
        let root = self.project_root(project).await?;
        let source = DocumentSource::Project {
            project: project.to_owned(),
            path: "share.md".into(),
        };
        let host = self.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let mut resources = Resources::new(source, Some(root), host, runtime, cancelled);
            resources.http = http;
            let mut loader = |source: &wisp_app::notebook::ShareImageSource, cap: u64| {
                resources.read_share(source, cap)
            };
            wisp_app::notebook::prepare_share_with_resources(&rows, &mut loader)
        })
        .await?
    }

    /// Typed desktop operation, outside the remote command allowlist. Source
    /// text is the immutable copy already opened by the user; no reread occurs.
    pub async fn rich_document_preview(
        &self,
        source: DocumentSource,
        format: DocumentFormat,
        text: String,
        truncated: bool,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Vec<Part>> {
        self.rich_document_preview_with_http(source, format, text, truncated, cancelled, None)
            .await
    }

    pub(crate) async fn rich_document_preview_with_http(
        &self,
        source: DocumentSource,
        format: DocumentFormat,
        text: String,
        truncated: bool,
        cancelled: Arc<AtomicBool>,
        http: Option<Box<dyn http_images::Transport>>,
    ) -> Result<Vec<Part>> {
        let root = match &source {
            DocumentSource::Project { project, .. } => Some(self.project_root(project).await?),
            DocumentSource::Ssh { .. } => None,
        };
        let host = self.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let mut resources = Resources::new(source, root, host, runtime, cancelled);
            resources.http = http;
            if format == DocumentFormat::Html {
                use wisp_app::notebook::HtmlImageSource;
                let mut loader = |source: &HtmlImageSource, cap: u64| match source {
                    HtmlImageSource::Relative(path) => resources.read(path, cap),
                    HtmlImageSource::Absolute(path) => resources.read_absolute(path, cap),
                    HtmlImageSource::Http(url) => resources.read_http(url, cap),
                };
                return wisp_app::notebook::read_html_document_with_resources(
                    &text,
                    truncated,
                    &mut loader,
                );
            }
            let mut loader = |relative: &str, cap: u64| resources.read(relative, cap);
            wisp_app::notebook::read_document(format, &text, truncated, &mut loader)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_runs::remote_file::{
        RemoteCommand, RemoteOutput, RemoteRunner, REMOTE_FILE_TEXT_PROTOCOL,
    };

    #[test]
    fn native_document_paths_keep_the_document_owner_and_cross_platform_semantics() {
        assert_eq!(
            resource_path("reports/a.html", "../fig/图.png", false).unwrap(),
            "fig/图.png"
        );
        assert_eq!(
            resource_path("/work/reports/a.html", "../fig/a.png", true).unwrap(),
            "/work/fig/a.png"
        );
        assert_eq!(
            resource_path("~/reports/a.ipynb", "../fig/a.png", true).unwrap(),
            "~/fig/a.png"
        );
        for (document, image, remote) in [
            ("a.html", "../a.png", false),
            ("/a.html", "../a.png", true),
            ("~/a.html", "../a.png", true),
            ("C:\\p\\a.html", "a.png", false),
            ("reports/a.html", "../.wisp/a.png", false),
        ] {
            assert!(resource_path(document, image, remote).is_err());
        }
    }

    #[tokio::test]
    async fn native_document_local_image_reads_enforce_scope_and_bytes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("fig")).unwrap();
        std::fs::create_dir(root.path().join(".wisp")).unwrap();
        std::fs::write(root.path().join("fig/图.png"), [0, 255, 1, 2]).unwrap();
        std::fs::write(root.path().join(".wisp/private.png"), [1]).unwrap();
        let path = resource_path("reports/a.html", "../fig/图.png", false).unwrap();
        let path = crate::files::resolve(root.path(), &path).await.unwrap();
        let mut read = 0;
        assert_eq!(read_local(&path, 4, &mut read).unwrap(), [0, 255, 1, 2]);
        assert_eq!(read, 4);
        assert!(read_local(&path, 3, &mut read).is_err());
        assert_eq!(read, 4); // metadata refusal reads no file bytes
        assert!(crate::files::resolve(root.path(), ".wisp/private.png")
            .await
            .is_err());
        assert!(crate::files::resolve(root.path(), "../outside.png")
            .await
            .is_err());
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("a.png"), [1]).unwrap();
            std::os::unix::fs::symlink(outside.path(), root.path().join("linked")).unwrap();
            assert!(crate::files::resolve(root.path(), "linked/a.png")
                .await
                .is_err());
        }
    }

    struct Answer {
        output: RemoteOutput,
        calls: usize,
    }
    impl RemoteRunner for Answer {
        fn run(&mut self, command: &RemoteCommand) -> std::result::Result<RemoteOutput, String> {
            self.calls += 1;
            assert!(command.args.last().unwrap().contains("head -c 5"));
            Ok(self.output.clone())
        }
    }

    #[test]
    fn native_document_ssh_image_reads_are_binary_bounded_and_complete() {
        let root = tempfile::tempdir().unwrap();
        let key = root.path().join("key");
        std::fs::write(&key, "fake key").unwrap();
        let mut context = wisp_store::ExecutionContext::new("ssh:test", "test").unwrap();
        context.config_json =
            serde_json::json!({"alias":"example.invalid","user":"lab","identity_file":key})
                .to_string();
        context.last_probe_status = Some("ok".into());
        for (total, body, accepted) in [
            (4, vec![0, 255, 1, 2], true),
            (5, vec![1; 5], false),
            (4, vec![1; 3], false),
            (3, vec![1; 4], false),
        ] {
            let mut stdout = b"login banner\n".to_vec();
            stdout.extend_from_slice(REMOTE_FILE_TEXT_PROTOCOL);
            stdout.extend_from_slice(format!("{total}\0").as_bytes());
            stdout.extend(&body);
            let mut runner = Answer {
                output: RemoteOutput {
                    status: 0,
                    stdout,
                    stderr: String::new(),
                },
                calls: 0,
            };
            let mut read = 0;
            let result = read_remote(&context, "/work/a 'quoted'.png", 4, &mut runner, &mut read);
            assert_eq!(result.is_ok(), accepted);
            assert_eq!(runner.calls, 1);
            assert!(read >= body.len() as u64);
            if accepted {
                assert_eq!(result.unwrap(), body);
            }
        }
    }

    #[test]
    fn share_resources_ssh_preparation_uses_binary_protocol_and_caches_success_or_failure() {
        use wisp_app::notebook::{
            prepare_share_with_resources, read_html_document_with_resources, HtmlImageSource,
            ShareImageSource,
        };
        struct FixtureRunner {
            body: Vec<u8>,
            declared: usize,
            calls: usize,
        }
        impl RemoteRunner for FixtureRunner {
            fn run(
                &mut self,
                command: &RemoteCommand,
            ) -> std::result::Result<RemoteOutput, String> {
                self.calls += 1;
                assert_eq!(command.context_id, "ssh:share-fixture");
                let script = command.args.last().unwrap();
                assert!(script.contains(&wisp_runs::remote_file::shell_single_quote(
                    "/work/a 'quoted' $(literal).png"
                )));
                let mut stdout = b"banner\n".to_vec();
                stdout.extend_from_slice(REMOTE_FILE_TEXT_PROTOCOL);
                stdout.extend_from_slice(format!("{}\0", self.declared).as_bytes());
                stdout.extend_from_slice(&self.body);
                Ok(RemoteOutput {
                    status: 0,
                    stdout,
                    stderr: String::new(),
                })
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let key = temp.path().join("fake-key");
        std::fs::write(&key, "not a real key").unwrap();
        let mut context =
            wisp_store::ExecutionContext::new("ssh:share-fixture", "Share fixture").unwrap();
        context.config_json =
            serde_json::json!({"alias":"example.invalid","user":"lab","identity_file":key})
                .to_string();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            1,
            image::Rgba([13, 29, 71, 255]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        let png = png.into_inner();
        let source = "<img src='ssh://share-fixture/work/a%20%27quoted%27%20%24%28literal%29.png' alt='first'><img src='ssh://share-fixture/work/a%20%27quoted%27%20%24%28literal%29.png?again' alt='second'>";
        let rows = [wisp_dto::native_conversations::ShareRow {
            role: "assistant".into(),
            text: source.into(),
        }];
        for complete in [true, false] {
            let mut runner = FixtureRunner {
                body: png.clone(),
                declared: png.len() + usize::from(!complete),
                calls: 0,
            };
            let mut read = 0;
            let prepared = prepare_share_with_resources(&rows, &mut |source, cap| {
                let ShareImageSource::Ssh { alias, path } = source else {
                    panic!("SSH reference")
                };
                assert_eq!(alias, "share-fixture");
                read_remote(&context, path, cap, &mut runner, &mut read)
            })
            .unwrap();
            assert_eq!(runner.calls, 1);
            assert!(read >= png.len() as u64);
            if complete {
                assert_eq!(prepared.images.len(), 1);
                let image = &prepared.images[0];
                assert_eq!(prepared.rows[0].text.matches(&image.uri).count(), 2);
                assert_eq!(
                    image::load_from_memory(&image.png)
                        .unwrap()
                        .to_rgba8()
                        .get_pixel(0, 0)
                        .0,
                    [13, 29, 71, 255]
                );
                assert_eq!(prepared.notices, ["Shared content HTML is static: scripts, interactive controls, and styles are not supported."]);
            } else {
                assert!(prepared.images.is_empty());
                assert!(!prepared.notices.is_empty());
                assert!(
                    prepared.rows[0].text.contains("first")
                        && prepared.rows[0].text.contains("second")
                );
            }
            // The same remote bytes also serve absolute file references in an
            // opened HTML document. The host supplies the captured context;
            // markup cannot select a different SSH alias.
            let html = source.replace("ssh://share-fixture", "file://");
            runner.calls = 0;
            let parts = read_html_document_with_resources(&html, false, &mut |source, cap| {
                let HtmlImageSource::Absolute(path) = source else {
                    panic!("absolute image")
                };
                read_remote(&context, path, cap, &mut runner, &mut read)
            })
            .unwrap();
            assert_eq!(runner.calls, 1);
            let Part::Html { text, images, .. } = &parts[0] else {
                panic!()
            };
            if complete {
                assert_eq!(images.len(), 1);
                assert_eq!(text.matches(&images[0].uri).count(), 2);
                assert_eq!(images[0].png, prepared.images[0].png);
            } else {
                assert!(images.is_empty());
                assert!(text.contains("first") && text.contains("second"));
                assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
            }
        }
    }
}
