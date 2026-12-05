//! Browser-authenticated downloads. Only the extension's staged file for the
//! current request is copied into the project; no embedded browser is used.
use super::*;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wisp_tools::ToolEvent;

pub(super) struct WebSaveAssetsTool {
    pub(super) bridge: Arc<Bridge>,
    pub(super) store: Store,
}

fn asset_url(value: &str, filters: &BrowserFilters) -> Result<String, String> {
    let value = value.trim();
    let url = url::Url::parse(value).map_err(|_| "asset URL must be an absolute HTTP(S) URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("asset URL must be HTTP(S), without embedded credentials".into());
    }
    if let Some(rule) = filters.blocked(value) {
        return Err(browser_filters::block_message(value, rule));
    }
    Ok(value.into())
}

fn filename(url: &str) -> String {
    let parsed = url::Url::parse(url).expect("validated URL");
    let name = parsed
        .path_segments()
        .and_then(|mut parts| parts.next_back())
        .unwrap_or_default();
    let name: String = name
        .chars()
        .take(128)
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim_matches(['.', ' ']);
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if name.is_empty() {
        "download.bin".into()
    } else if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
        })
    {
        format!("download-{name}")
    } else {
        name.into()
    }
}

fn destination(root: &Path, directory: &str, name: &str) -> Result<PathBuf, String> {
    let directory = shared::project_relative_path(root, directory)?;
    // Check the closest existing ancestor, including symlinks/junctions,
    // before creating the destination or contacting the browser.
    wisp_tools::safety::validate_file_path(root, &directory.join(name).to_string_lossy())
}

fn staged_file(reply: &Value, expected: &str, downloads: Option<&Path>) -> Result<PathBuf, String> {
    if reply.get("ok").and_then(Value::as_bool) == Some(false)
        || reply.get("interrupted").and_then(Value::as_bool) == Some(true)
        || reply.get("timed_out").and_then(Value::as_bool) == Some(true)
        || reply
            .get("state")
            .and_then(Value::as_str)
            .is_some_and(|state| state != "complete")
    {
        return Err("The browser download did not complete; no asset was imported".into());
    }
    let absolute = reply
        .get("absolute_path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty());
    let reported = reply
        .get("filename")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty());
    let path = match absolute.or(reported).map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => downloads
            .ok_or("The browser did not report an absolute download path")?
            .join(path),
        None => return Err("The browser did not report a staged download path".into()),
    };
    // The tool supplies a fresh UUID filename to the extension. Its response
    // cannot make us copy an unrelated file, even from a custom Downloads dir.
    if path.file_name().and_then(|name| name.to_str()) != Some(expected)
        || path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            != Some("WispBrowserStaging")
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("The browser returned a file outside this download's staging path".into());
    }
    Ok(path)
}

fn cancelled(env: &dyn ToolEnv) -> Result<(), String> {
    if env.is_cancelled() {
        Err("Browser asset download stopped; the browser may still finish its download".into())
    } else {
        Ok(())
    }
}

async fn wait_for_cancel(env: &dyn ToolEnv) {
    while !env.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn copy_asset(
    env: &dyn ToolEnv,
    staged: &Path,
    target: &Path,
    expected_size: Option<u64>,
) -> Result<(u64, String), String> {
    // Old extensions omit state; Chrome publishes the final filename only
    // after completion. Allow its final rename to arrive, never a .crdownload.
    let mut found = false;
    for _ in 0..20 {
        cancelled(env)?;
        if let Ok(meta) = tokio::fs::symlink_metadata(staged).await {
            if !meta.is_file() || meta.file_type().is_symlink() {
                return Err("The staged browser asset is not a regular file".into());
            }
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !found {
        return Err("The browser's completed download is not available on this computer".into());
    }
    let mut source = tokio::fs::File::open(staged)
        .await
        .map_err(|e| format!("Open staged asset: {e}"))?;
    let size = source.metadata().await.map_err(|e| e.to_string())?.len();
    if expected_size.is_some_and(|expected| expected != size) {
        return Err(
            "The staged download size does not match the completed browser response".into(),
        );
    }
    let parent = target.parent().ok_or("Missing asset destination")?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| e.to_string())?;
    let target =
        wisp_tools::safety::validate_file_path(env.project_root(), &target.to_string_lossy())?;
    let mut output = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .await
        .map_err(|e| format!("Create asset without replacing an existing file: {e}"))?;
    let copied = async {
        let mut count = 0u64;
        let mut sha = Sha256::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            cancelled(env)?;
            let n = source.read(&mut buffer).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            output
                .write_all(&buffer[..n])
                .await
                .map_err(|e| e.to_string())?;
            sha.update(&buffer[..n]);
            count += n as u64;
        }
        if count != size {
            return Err("The staged browser asset changed while being imported".into());
        }
        cancelled(env)?;
        output.flush().await.map_err(|e| e.to_string())?;
        Ok((count, hex::encode(sha.finalize())))
    }
    .await;
    drop(output);
    if copied.is_err() {
        let _ = tokio::fs::remove_file(&target).await;
    }
    copied
}

impl WebSaveAssetsTool {
    async fn save(&self, args: &Value, env: &dyn ToolEnv) -> Result<Value, String> {
        let urls = args
            .get("urls")
            .and_then(Value::as_array)
            .ok_or("urls must be an array")?;
        if urls.is_empty() || urls.len() > 32 {
            return Err("Provide between 1 and 32 asset URLs".into());
        }
        let filters = browser_filters::load(&self.store).await;
        // Validate the entire batch first, so a malformed later URL does not
        // start an earlier download before failing.
        let urls: Vec<String> = urls
            .iter()
            .map(|url| {
                asset_url(
                    url.as_str().ok_or("Each asset URL must be a string")?,
                    &filters,
                )
            })
            .collect::<Result<_, _>>()?;
        let referrer = args
            .get("referrer")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !referrer.is_empty() {
            asset_url(referrer, &filters)?;
        }
        let directory = args
            .get("dest_dir")
            .and_then(Value::as_str)
            .unwrap_or("browser-assets");
        destination(env.project_root(), directory, ".wisp-destination-check")?;
        let scope = scope(env);
        if scope.is_empty() {
            return Err("Browser downloads require a conversation".into());
        }
        let requested = tab_arg(args)?;
        self.bridge.authorize_tab(&scope, requested, env).await?;
        let tab = self.bridge.target(&scope, requested)?;
        if self.bridge.waits_for_human(tab) {
            return Err(needs_human_block_message());
        }
        self.bridge.require_capability("asset_download")?;
        let mut saved = Vec::new();
        for url in urls {
            let next: Result<Value, String> = async {
            cancelled(env)?;
            // Recheck the live ownership between downloads, after any closure
            // or reconnect. The command never enters through web_execute_js.
            self.bridge.target(&scope, Some(tab))?;
            let nonce = uuid::Uuid::new_v4();
            let name = filename(&url);
            let staging_name = format!("{nonce}-{name}");
            let mut target = destination(env.project_root(), directory, &name)?;
            if target.symlink_metadata().is_ok() {
                target = destination(env.project_root(), directory, &staging_name)?;
            }
            let command =
                json!({"cmd":"download", "url":url, "referrer":referrer, "filename":staging_name});
            let code = command.to_string();
            let request =
                self.bridge
                    .request(Some(tab), &code, Duration::from_millis(MAX_TIMEOUT_MS));
            let reply = tokio::select! {
                biased;
                _ = wait_for_cancel(env) => return Err("Browser asset download stopped; the browser may still finish its download".into()),
                reply = request => reply?,
            };
            if let Some(url) = reply.value.get("final_url").and_then(Value::as_str) {
                asset_url(url, &filters)?;
            }
            let staged = staged_file(
                &reply.value,
                &staging_name,
                shared::download_directory().as_deref(),
            )?;
            let expected_size = reply.value.get("bytes").and_then(Value::as_u64);
            let (bytes, sha256) = copy_asset(env, &staged, &target, expected_size).await?;
            let root = dunce::canonicalize(env.project_root()).map_err(|e| e.to_string())?;
            let relative = target
                .strip_prefix(&root)
                .map_err(|_| "Asset destination left the project")?
                .to_string_lossy()
                .replace('\\', "/");
            env.emit(ToolEvent::FileChanged {
                path: relative.clone(),
            })
            .await;
            Ok(json!({"source_url":url,"path":relative,"copied_bytes":bytes,"sha256":sha256}))
            }.await;
            match next {
                Ok(asset) => saved.push(asset),
                Err(error) if saved.is_empty() => return Err(error),
                Err(error) => {
                    return Err(format!(
                        "{error}\nAlready saved assets: {}",
                        render(&json!(saved))
                    ))
                }
            }
        }
        self.bridge.select(&scope, tab);
        Ok(json!({"saved":saved,"dest_dir":directory,"tab_id":tab}))
    }
}

#[async_trait]
impl Tool for WebSaveAssetsTool {
    fn name(&self) -> &str {
        "web_save_assets"
    }
    fn minimum_approval(&self) -> Approval {
        Approval::Ask
    }
    fn preview(&self, args: &Value) -> String {
        format!(
            "save {} browser asset(s)",
            args.get("urls")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        )
    }
    fn schema(&self) -> ToolSchema {
        ToolSchema::new(self.name(), "Save images, PDFs or other page assets through the user's connected browser and its signed-in session. Use a tab in this conversation's scope. Downloads are staged by the extension, then copied into the project without overwriting existing files and recorded as artifacts. Request at most 32 URLs per call.", json!({
            "type":"object", "properties":{
                "urls":{"type":"array","items":{"type":"string"}},
                "referrer":{"type":"string"},
                "dest_dir":{"type":"string","description":"Project-relative destination; default browser-assets"},
                "switch_tab_id":{"type":["integer","string"]},
                "session":{"type":"string","enum":["shared","workspace"]}
            }, "required":["urls"]
        }))
    }
    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        let bridge = match self.bridge.for_tool(args, env) {
            Ok(bridge) => bridge,
            Err(error) => return ToolResult::fail(error),
        };
        let tool = Self {
            bridge,
            store: self.store.clone(),
        };
        finish(tool.save(args, env).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_assets_filenames_are_portable_and_keep_the_extension() {
        assert_eq!(filename("https://example.org/CON.pdf"), "download-CON.pdf");
        assert_eq!(
            filename("https://example.org/LPT1.txt"),
            "download-LPT1.txt"
        );
        assert_eq!(
            filename("https://example.org/paper.pdf?download=1"),
            "paper.pdf"
        );
        assert_eq!(filename("https://example.org/"), "download.bin");
    }
    #[test]
    fn browser_assets_accept_only_completed_correlated_staging_files() {
        let root = tempfile::tempdir().unwrap();
        let expected = "unique-request-paper.pdf";
        let good = root.path().join("WispBrowserStaging").join(expected);
        assert_eq!(
            staged_file(
                &json!({"state":"complete","absolute_path":good}),
                expected,
                None
            )
            .unwrap(),
            good
        );
        assert_eq!(
            staged_file(
                &json!({"filename":format!("WispBrowserStaging/{expected}")}),
                expected,
                Some(root.path())
            )
            .unwrap(),
            good
        );
        for reply in [
            json!({"state":"in_progress","absolute_path":good}),
            json!({"ok":false,"absolute_path":good}),
            json!({"timed_out":true,"absolute_path":good}),
            json!({"absolute_path":root.path().join(expected)}),
            json!({"absolute_path":root.path().join("WispBrowserStaging/other.pdf")}),
        ] {
            assert!(staged_file(&reply, expected, None).is_err(), "{reply}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn browser_assets_reject_destinations_through_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escaped")).unwrap();
        assert!(destination(root.path(), "escaped", "data.csv").is_err());
    }
}
