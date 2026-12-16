//! Handoff packages: a conversation's agent gathers what a task needs into
//! one project folder with a prompt, and the researcher takes it to a server
//! and starts Codex or Claude Code there by hand. Wisp starts nothing and
//! connects to nothing; that keeps permissions, logins and sandboxing with
//! the person at the other terminal, and is the line between this and
//! `subagent_tool` / `delegation_tool`, which run the work themselves.
//!
//! The prompt carries `wisp-handoff:<id>`. When the finished conversation is
//! imported, `codex_import` records that id and `session_intake` finds the
//! package again by its manifest, so the result card knows what was asked for.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use wisp_llm::ToolSchema;
use wisp_store::Store;
use wisp_tools::{Tool, ToolEnv, ToolEvent, ToolResult};

const PREPARE_HANDOFF_TOOL: &str = "prepare_handoff";
const MARKER: &str = "wisp-handoff:";
const ID_LEN: usize = 12;
/// Project folder holding one sub-folder per package.
const PACKAGES_DIR: &str = "handoffs";
const MANIFEST_FILE: &str = "handoff.json";
const PROMPT_FILE: &str = "PROMPT.md";
const MANIFEST_SCHEMA: &str = "wisp.handoff.v1";
const MAX_TITLE_CHARS: usize = 80;
const MAX_INSTRUCTIONS_CHARS: usize = 40_000;
const MAX_FILES: usize = 2_000;
/// Larger inputs belong on the server already; name them as remote paths.
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct ExpectedOutput {
    /// Relative to the package folder.
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct PackagedFile {
    /// Path inside the package.
    path: String,
    /// Where it came from, relative to the project root.
    source: String,
    size_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct HandoffManifest {
    schema: String,
    pub(crate) id: String,
    pub(crate) title: String,
    /// "codex" or "claude".
    agent: String,
    /// The conversation that prepared the package.
    source_session_id: String,
    created_at: i64,
    files: Vec<PackagedFile>,
    #[serde(default)]
    remote_paths: Vec<String>,
    #[serde(default)]
    pub(crate) expected_outputs: Vec<ExpectedOutput>,
}

/// The first handoff id mentioned in a transcript, oldest text first. The
/// marker may sit in the opening prompt or in the output of a command that
/// read `PROMPT.md`.
pub(crate) fn marker_in<'a>(texts: impl Iterator<Item = &'a str>) -> Option<String> {
    texts
        .flat_map(|text| text.split(MARKER).skip(1))
        .find_map(|rest| {
            let id = rest
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>();
            (id.len() == ID_LEN && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
        })
}

/// The package with this id and its folder relative to the project root.
pub(crate) fn find_package(root: &Path, id: &str) -> Option<(HandoffManifest, String)> {
    std::fs::read_dir(root.join(PACKAGES_DIR))
        .ok()?
        .flatten()
        .find_map(|entry| {
            let path = entry.path().join(MANIFEST_FILE);
            if std::fs::metadata(&path).ok()?.len() > MAX_MANIFEST_BYTES {
                return None;
            }
            let manifest: HandoffManifest =
                serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            let folder = entry.file_name().into_string().ok()?;
            (manifest.id == id).then(|| (manifest, format!("{PACKAGES_DIR}/{folder}")))
        })
}

#[derive(Debug, Deserialize)]
struct HandoffArgs {
    title: String,
    agent: String,
    instructions: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    remote_paths: Vec<String>,
    #[serde(default)]
    expected_outputs: Vec<ExpectedOutput>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    server_dir: Option<String>,
}

impl HandoffArgs {
    fn parse(args: &Value) -> Result<Self, String> {
        let mut parsed: Self =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        parsed.title = parsed
            .title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if parsed.title.is_empty() || parsed.title.chars().count() > MAX_TITLE_CHARS {
            return Err(format!("title must be 1 to {MAX_TITLE_CHARS} characters"));
        }
        if !matches!(parsed.agent.as_str(), "codex" | "claude") {
            return Err("agent must be \"codex\" or \"claude\"".into());
        }
        parsed.instructions = parsed.instructions.trim().to_string();
        if parsed.instructions.is_empty()
            || parsed.instructions.chars().count() > MAX_INSTRUCTIONS_CHARS
        {
            return Err(format!(
                "instructions must be 1 to {MAX_INSTRUCTIONS_CHARS} characters"
            ));
        }
        for path in &parsed.remote_paths {
            if path.trim().is_empty() || path.contains(['\n', '\r', '\0', '`']) {
                return Err(format!("invalid remote path: {path:?}"));
            }
        }
        for output in &mut parsed.expected_outputs {
            output.path = relative_posix(&output.path).ok_or_else(|| {
                format!(
                    "expected output '{}' must be a path inside the package, such as outputs/result.csv",
                    output.path
                )
            })?;
        }
        Ok(parsed)
    }
}

/// A plain relative path with `/` separators, or `None` when it is absolute,
/// climbs out, or cannot be quoted in the prompt.
fn relative_posix(path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    if path.starts_with('/') || path.contains([':', '\n', '\r', '\0', '`']) {
        return None;
    }
    let parts = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

/// Folder name from the title; non-ASCII titles keep their letters, which
/// every supported file system and `scp` accept.
fn folder_slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().take(40) {
        if c.is_alphanumeric() {
            slug.extend(c.to_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() { "task" } else { slug }.to_string()
}

/// Regular files named by `requested`, as (source, path relative to root).
/// Directories are walked without following links or entering hidden folders.
fn collect_files(root: &Path, requested: &[String]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let root = dunce::canonicalize(root).map_err(|error| error.to_string())?;
    let mut files = std::collections::BTreeMap::new();
    let mut total = 0_u64;
    for path in requested {
        let real = wisp_tools::safety::resolve_under_root(&root, path)?;
        if real == root {
            return Err("name the files or folders the task needs, not the whole project".into());
        }
        let walk = walkdir::WalkDir::new(&real)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
            });
        for entry in walk {
            let entry = entry.map_err(|error| error.to_string())?;
            if !entry.file_type().is_file() {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(&root)
                .map_err(|error| error.to_string())?
                .to_path_buf();
            if relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(format!("path '{path}' is not inside the project"));
            }
            let size = entry.metadata().map_err(|error| error.to_string())?.len();
            if files.insert(relative, entry.path().to_path_buf()).is_none() {
                total = total.saturating_add(size);
            }
            if files.len() > MAX_FILES {
                return Err(format!(
                    "more than {MAX_FILES} files; pack them into one archive first or name fewer folders"
                ));
            }
            if total > MAX_TOTAL_BYTES {
                return Err(
                    "the files exceed 2 GiB; keep large data on the server and name it in remote_paths"
                        .into(),
                );
            }
        }
    }
    Ok(files
        .into_iter()
        .map(|(relative, source)| (source, relative))
        .collect())
}

fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn human_size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0),
    }
}

/// The prompt for the other agent. It must stand on its own: that agent sees
/// this file and the package, never the conversation.
fn render_prompt(manifest: &HandoffManifest, instructions: &str) -> String {
    let mut out = format!(
        "# {}\n\nHandoff id: {MARKER}{} (leave this line in place; it links your result back to the request)\n\n## Task\n\n{instructions}\n\n## Working folder\n\nWork in the folder that holds this file. Do not change anything outside it unless the task says so.\n",
        manifest.title, manifest.id
    );
    if !manifest.files.is_empty() {
        out.push_str("\n## Input files\n\n");
        for file in &manifest.files {
            out.push_str(&format!(
                "- `{}` ({})\n",
                file.path,
                human_size(file.size_bytes)
            ));
        }
        out.push_str("\nPaths under `files/` mirror the original project layout. Read them; do not edit them in place.\n");
    }
    if !manifest.remote_paths.is_empty() {
        out.push_str("\n## Data already on this server\n\n");
        for path in &manifest.remote_paths {
            out.push_str(&format!("- `{path}`\n"));
        }
    }
    out.push_str("\n## Deliverables\n\n");
    for output in &manifest.expected_outputs {
        if output.description.trim().is_empty() {
            out.push_str(&format!("- `{}`\n", output.path));
        } else {
            out.push_str(&format!(
                "- `{}`: {}\n",
                output.path,
                output.description.trim()
            ));
        }
    }
    out.push_str(
        "\nPut every other result under `outputs/` as well, scripts included.\n\n## When you finish\n\nCheck that each deliverable exists and opens. Then close with one message, in the language of the task above, that states: what you did, the conclusion, each file you produced and what it holds, and anything unfinished, uncertain or different from the request. If you cannot finish, say what blocked you and what is already usable.\n",
    );
    out
}

/// Copy the files and write the prompt and manifest. The folder appears under
/// its final name only once it is complete.
fn build_package(
    root: &Path,
    session_id: &str,
    args: &HandoffArgs,
    cancelled: &dyn Fn() -> bool,
) -> Result<(HandoffManifest, String), String> {
    let sources = collect_files(root, &args.files)?;
    let now = chrono::Local::now();
    let id = uuid::Uuid::new_v4().simple().to_string()[..ID_LEN].to_string();
    let name = format!(
        "{}-{}-{}",
        now.format("%Y%m%d"),
        folder_slug(&args.title),
        &id[..4]
    );
    // Checks the packages folder is not a link out of the project.
    let prompt_path = format!("{PACKAGES_DIR}/{name}/{PROMPT_FILE}");
    let folder = wisp_tools::safety::validate_file_path(root, &prompt_path)?
        .parent()
        .ok_or("invalid package folder")?
        .to_path_buf();
    let staging = folder.with_file_name(format!(".{name}.partial"));
    let build = || -> Result<HandoffManifest, String> {
        std::fs::create_dir_all(staging.join("outputs")).map_err(|error| error.to_string())?;
        let mut files = Vec::with_capacity(sources.len());
        for (source, relative) in &sources {
            if cancelled() {
                return Err("interrupted by user".into());
            }
            let destination = staging.join("files").join(relative);
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            let size_bytes = std::fs::copy(source, &destination)
                .map_err(|error| format!("{}: {error}", relative.display()))?;
            files.push(PackagedFile {
                path: format!("files/{}", posix(relative)),
                source: posix(relative),
                size_bytes,
            });
        }
        let manifest = HandoffManifest {
            schema: MANIFEST_SCHEMA.into(),
            id,
            title: args.title.clone(),
            agent: args.agent.clone(),
            source_session_id: session_id.to_string(),
            created_at: now.timestamp(),
            files,
            remote_paths: args.remote_paths.clone(),
            expected_outputs: args.expected_outputs.clone(),
        };
        std::fs::write(
            staging.join(PROMPT_FILE),
            render_prompt(&manifest, &args.instructions),
        )
        .map_err(|error| error.to_string())?;
        std::fs::write(
            staging.join(MANIFEST_FILE),
            serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        std::fs::rename(&staging, &folder).map_err(|error| error.to_string())?;
        Ok(manifest)
    };
    let built = build();
    if built.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    built.map(|manifest| (manifest, name))
}

/// The copy and start commands the researcher runs in their own terminal.
fn manual_steps(
    folder: &Path,
    name: &str,
    agent: &str,
    connection: Option<&crate::ssh_hosts::SshConnection>,
    server_dir: &str,
) -> Result<String, String> {
    let quote = crate::codex_import::shell_single_quote;
    let mut steps = String::new();
    if let Some(connection) = connection {
        let mut copy = String::from("scp -r");
        if let Some(port) = connection.port {
            copy.push_str(&format!(" -P {port}"));
        }
        if let Some(identity) = connection.identity_file.as_deref() {
            if !identity.trim().is_empty() {
                copy.push_str(&format!(" -i {}", quote(identity)));
            }
        }
        steps.push_str(&format!(
            "Copy (on this computer):\n{copy} {} {}:{}\n\n",
            quote(&folder.to_string_lossy()),
            connection.target()?,
            quote(&format!("{server_dir}/"))
        ));
    }
    // `~` must stay outside the quotes for the shell to expand it.
    let remote = match server_dir.strip_prefix("~/") {
        Some(rest) => format!("~/{}", quote(&format!("{rest}/{name}"))),
        None if server_dir == "~" => format!("~/{}", quote(name)),
        None => quote(&format!("{server_dir}/{name}")),
    };
    steps.push_str(&format!(
        "Start (on the server):\ncd {remote} && {agent} \"$(cat {PROMPT_FILE})\""
    ));
    Ok(steps)
}

/// The `prepare_handoff` tool of one mainline conversation.
pub(crate) struct PrepareHandoffTool {
    store: Store,
    frame_id: String,
}

impl PrepareHandoffTool {
    pub(crate) fn new(store: Store, frame_id: impl Into<String>) -> Self {
        Self {
            store,
            frame_id: frame_id.into(),
        }
    }

    async fn prepare(&self, args: &Value, env: &dyn ToolEnv) -> Result<String, String> {
        let args = HandoffArgs::parse(args)?;
        let connection = match args.server.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(server) => {
                let context_id = if server.starts_with("ssh:") {
                    server.to_string()
                } else {
                    format!("ssh:{server}")
                };
                let context = self
                    .store
                    .get_execution_context(&context_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("server '{server}' is not registered in Wisp"))?;
                Some(crate::ssh_hosts::SshConnection::from_execution_context(
                    &context,
                )?)
            }
        };
        let server_dir = match args.server_dir.as_deref().map(str::trim) {
            None | Some("") => "~".to_string(),
            Some(dir) if dir.contains(['\n', '\r', '\0']) => {
                return Err("invalid server_dir".into())
            }
            Some("/") => return Err("server_dir cannot be the root folder".into()),
            Some(dir) => dir.trim_end_matches('/').to_string(),
        };
        let root = env.project_root().to_path_buf();
        let (manifest, name) = build_package(&root, &self.frame_id, &args, &|| env.is_cancelled())?;
        let folder = format!("{PACKAGES_DIR}/{name}");
        for file in [PROMPT_FILE, MANIFEST_FILE] {
            env.emit(ToolEvent::FileChanged {
                path: format!("{folder}/{file}"),
            })
            .await;
        }
        let total = manifest
            .files
            .iter()
            .map(|file| file.size_bytes)
            .sum::<u64>();
        let steps = manual_steps(
            &root.join(PACKAGES_DIR).join(&name),
            &name,
            &args.agent,
            connection.as_ref(),
            &server_dir,
        )?;
        Ok(format!(
            "Handoff package ready: {folder}\nPrompt: {folder}/{PROMPT_FILE}\nFiles copied: {} ({})\n\n{steps}\n\nNothing was sent or started. Tell the researcher the folder, show these commands in code blocks, and explain that after the other agent finishes they import its conversation (Edit menu, Import {} conversations, pick the server) and open Results there to review the summary and choose which files to bring back.",
            manifest.files.len(),
            human_size(total),
            if args.agent == "codex" {
                "Codex"
            } else {
                "Claude Code"
            },
        ))
    }
}

#[async_trait]
impl Tool for PrepareHandoffTool {
    fn name(&self) -> &str {
        PREPARE_HANDOFF_TOOL
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            PREPARE_HANDOFF_TOOL,
            "Prepare a task for a Codex or Claude Code session that the researcher starts by hand, usually on a server: copies the named project files into a new folder under handoffs/, writes a self-contained PROMPT.md and returns the commands to copy the folder and start the agent. Use it only when the researcher asks to hand a task to Codex or Claude Code. It sends nothing and starts nothing; use dispatch_subagent or a Run when you should do the work yourself. The other agent sees only the folder, never this conversation, so put every decision, parameter, path and acceptance criterion it needs into instructions.",
            json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Short task title (up to 80 characters)."
                    },
                    "agent": {
                        "type": "string",
                        "enum": ["codex", "claude"],
                        "description": "Which command-line agent will take the task."
                    },
                    "instructions": {
                        "type": "string",
                        "description": "The complete task in Markdown, in the researcher's language: background, what to do, parameters, constraints and how to tell it worked. Refer to copied files as files/<project path>."
                    },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Project files or folders to copy, as project paths. Include only what the task needs; leave out credentials."
                    },
                    "remote_paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Data that is already on the server and should be used in place."
                    },
                    "expected_outputs": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {
                                    "type": "string",
                                    "description": "Path inside the package, normally under outputs/."
                                },
                                "description": { "type": "string" }
                            },
                            "required": ["path"]
                        },
                        "description": "Deliverables to check when the result comes back."
                    },
                    "server": {
                        "type": "string",
                        "description": "Alias of a registered SSH server, to fill in the copy command. Optional."
                    },
                    "server_dir": {
                        "type": "string",
                        "description": "Existing folder on the server to copy the package into. Defaults to the home folder."
                    }
                },
                "required": ["title", "agent", "instructions", "expected_outputs"]
            }),
        )
    }

    fn preview(&self, args: &Value) -> String {
        args.get("title")
            .and_then(Value::as_str)
            .map(|title| title.trim().chars().take(MAX_TITLE_CHARS).collect())
            .unwrap_or_default()
    }

    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        if env.is_cancelled() {
            return ToolResult::fail("interrupted by user");
        }
        match self.prepare(args, env).await {
            Ok(report) => ToolResult::ok(report),
            Err(error) => ToolResult::fail(format!("prepare_handoff error: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Env {
        root: PathBuf,
        changed: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ToolEnv for Env {
        fn project_root(&self) -> &Path {
            &self.root
        }
        async fn confirm(&self, _message: &str) -> bool {
            true
        }
        async fn emit(&self, event: ToolEvent) {
            if let ToolEvent::FileChanged { path } = event {
                self.changed.lock().unwrap().push(path);
            }
        }
    }

    async fn fixture() -> (tempfile::TempDir, Env, PrepareHandoffTool) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(root.join("data/.cache")).unwrap();
        std::fs::write(root.join("data/counts.csv"), "gene,n\n").unwrap();
        std::fs::write(root.join("data/.cache/x"), "skip").unwrap();
        std::fs::write(root.join("run.R"), "1").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "outside").unwrap();
        let store = Store::open(&dir.path().join("store.sqlite")).await.unwrap();
        let env = Env {
            root,
            changed: Mutex::new(vec![]),
        };
        (dir, env, PrepareHandoffTool::new(store, "frame"))
    }

    fn args(files: Value) -> Value {
        json!({
            "title": "差异表达 rerun",
            "agent": "codex",
            "instructions": "Run the model on files/data/counts.csv.",
            "files": files,
            "remote_paths": ["/data/genome.fa"],
            "expected_outputs": [{"path": "./outputs/deg.csv", "description": "ranked genes"}],
        })
    }

    #[tokio::test]
    async fn package_holds_files_prompt_and_a_findable_manifest() {
        let (_dir, env, tool) = fixture().await;
        let result = tool.run(&args(json!(["data", "run.R"])), &env).await;
        assert!(result.success, "{}", result.content);
        let prompt_rel = env.changed.lock().unwrap()[0].clone();
        assert!(prompt_rel.starts_with("handoffs/") && prompt_rel.ends_with("/PROMPT.md"));
        let prompt = std::fs::read_to_string(env.root.join(&prompt_rel)).unwrap();
        for expected in [
            "# 差异表达 rerun",
            "`files/data/counts.csv`",
            "`files/run.R`",
            "`/data/genome.fa`",
            "`outputs/deg.csv`: ranked genes",
        ] {
            assert!(prompt.contains(expected), "{expected} missing:\n{prompt}");
        }
        assert!(!prompt.contains(".cache"));

        // The marker in the prompt leads back to this package.
        let id = marker_in([prompt.as_str()].into_iter()).unwrap();
        let (manifest, folder) = find_package(&env.root, &id).unwrap();
        assert_eq!(manifest.title, "差异表达 rerun");
        assert_eq!(manifest.source_session_id, "frame");
        assert_eq!(manifest.expected_outputs[0].path, "outputs/deg.csv");
        assert_eq!(format!("{folder}/PROMPT.md"), prompt_rel);
        assert!(env.root.join(&folder).join("outputs").is_dir());
        assert!(find_package(&env.root, "000000000000").is_none());
        assert!(result.content.contains("codex \"$(cat PROMPT.md)\""));
        assert!(!result.content.contains("scp"));
    }

    #[tokio::test]
    async fn refuses_paths_outside_the_project_and_leaves_nothing_behind() {
        let (_dir, env, tool) = fixture().await;
        for files in [
            json!(["../secret.txt"]),
            json!(["missing.csv"]),
            json!(["."]),
        ] {
            let result = tool.run(&args(files), &env).await;
            assert!(!result.success, "{}", result.content);
        }
        let mut escaping = args(json!(["run.R"]));
        escaping["expected_outputs"] = json!([{"path": "../elsewhere.csv"}]);
        assert!(!tool.run(&escaping, &env).await.success);
        assert!(!env.root.join(PACKAGES_DIR).exists());
        assert!(env.changed.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_registered_server_fills_in_the_copy_command() {
        let (_dir, env, tool) = fixture().await;
        let mut request = args(json!(["run.R"]));
        request["server"] = json!("gpu");
        request["server_dir"] = json!("~/my work/");
        let missing = tool.run(&request, &env).await;
        assert!(missing.content.contains("not registered"));

        let mut context = wisp_store::ExecutionContext::new("ssh:gpu", "gpu").unwrap();
        context.config_json = r#"{"alias":"gpu"}"#.into();
        tool.store.upsert_execution_context(&context).await.unwrap();
        let result = tool.run(&request, &env).await;
        assert!(result.success, "{}", result.content);
        assert!(result.content.contains("scp -r "));
        assert!(result.content.contains("gpu:'~/my work/'"));
        assert!(result.content.contains("cd ~/'my work/"));
    }

    #[test]
    fn marker_needs_a_whole_id() {
        let found = |text: &str| marker_in([text].into_iter());
        assert_eq!(
            found("x wisp-handoff:0123456789ab (keep)").as_deref(),
            Some("0123456789ab")
        );
        assert_eq!(found("wisp-handoff:<id>"), None);
        assert_eq!(found("wisp-handoff:0123456789abcdef"), None);
        assert_eq!(
            found("wisp-handoff:<id> then wisp-handoff:ba9876543210").as_deref(),
            Some("ba9876543210")
        );
    }
}
