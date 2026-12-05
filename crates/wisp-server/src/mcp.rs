//! MCP servers the user added: where they are, the connections to them, and
//! the tools they give a turn. A server that cannot be reached costs a turn
//! nothing but its tools; why is kept for Settings to show.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc, time::Duration};
pub use wisp_dto::native_mcp::McpTransport;
use wisp_mcp::{McpClient, McpTool};
use wisp_store::Store;

/// The saved servers: a JSON array of [`McpServer`]. Tokens are not in it.
const SERVERS: &str = "desktop.mcp_servers";
/// How long a server gets to start and say what it offers.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Function names are held to 64 characters by the strictest providers.
const NAME_LIMIT: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    /// The environment variables a program is started with, by name; their
    /// values are in the system keychain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// The headers sent to an HTTP server, by name; their values are in the
    /// system keychain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    /// This server's own route: empty follows the Network page's connector
    /// route, `none` connects directly, else a proxy's address. Programs
    /// receive it through their proxy environment variables.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy: String,
    /// OAuth is explicit: a missing/expired sign-in must never silently fall
    /// back to anonymous access or a token from another authentication mode.
    #[serde(default)]
    pub oauth: bool,
}

/// What a connection is made with besides where the server is: the bearer
/// token, and the environment variables and headers with their values. A
/// change means a new connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub failure: Option<String>,
    pub token: Option<String>,
    pub env: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    /// A plugin's server: started in this folder, its plugin's root, with a
    /// cleared environment that keeps only [`PASSTHROUGH`].
    pub plugin: Option<(std::path::PathBuf, std::path::PathBuf)>,
}

/// What a plugin's server keeps of this app's environment: the plumbing
/// runtimes need and where your settings are, never a token.
const PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "PATHEXT",
    "COMSPEC",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

/// A name a program's environment can have: letters, digits and `_`, not
/// starting with a digit.
pub(crate) fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A name an HTTP header can have.
pub(crate) fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

/// A value that fits on one line and is not too long.
pub(crate) fn valid_value(value: &str) -> bool {
    value.len() <= 8_192 && !value.contains(['\r', '\n', '\0'])
}

impl McpServer {
    /// The part of a tool's name that says which server it is from.
    pub fn slug(&self) -> String {
        let slug: String = self
            .name
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        let slug = slug.trim_matches('_').to_owned();
        if slug.is_empty() {
            "server".into()
        } else {
            slug.chars().take(24).collect()
        }
    }

    /// The name the model calls one of this server's tools by: letters,
    /// digits, `_` and `-` only, and never longer than providers allow.
    pub fn tool_name(&self, tool: &str) -> String {
        let tool: String = tool
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        // The approval card and the usage ranking add "mcp:" themselves.
        format!("{}__{tool}", self.slug())
            .chars()
            .take(NAME_LIMIT)
            .collect()
    }

    /// Refuses a server that could not work as written.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.oauth || matches!(self.transport, McpTransport::Http { .. }),
            "OAuth is available only for HTTP MCP servers"
        );
        let name = self.name.trim();
        ensure!(!name.is_empty(), "Give the server a name");
        ensure!(
            name.chars().count() <= 60,
            "Server names are limited to 60 characters"
        );
        match &self.transport {
            McpTransport::Stdio { command, cwd, .. } => {
                ensure!(
                    !command.trim().is_empty(),
                    "Enter the command that starts it"
                );
                ensure!(
                    cwd.as_ref().is_none_or(
                        |path| path.len() <= 8192 && !path.chars().any(char::is_control)
                    ),
                    "Enter a working folder without control characters, up to 8192 bytes"
                );
            }
            McpTransport::Http { url } => {
                let url = url.trim();
                ensure!(
                    url.starts_with("https://") || url.starts_with("http://"),
                    "Enter the server's URL, starting with https:// or http://"
                );
            }
        }
        Ok(())
    }
}

/// One launch boundary for user and plugin programs. A plugin keeps its own
/// isolated folder/environment; a user's optional folder is passed literally
/// to the child, without shell expansion or a fallback on launch failure.
fn stdio_command(
    command: &str,
    args: &[String],
    cwd: Option<&str>,
    with: &Credentials,
    proxy: &str,
) -> tokio::process::Command {
    let mut program = tokio::process::Command::new(command.trim());
    program.args(args);
    if let Some((cwd, root)) = &with.plugin {
        program.current_dir(cwd).env_clear();
        program.envs(
            PASSTHROUGH
                .iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (*key, value))),
        );
        program
            .env("WISP_PLUGIN_ROOT", root)
            .env("CLAUDE_PLUGIN_ROOT", root);
        if !proxy.is_empty() {
            program.envs(wisp_tools::network::proxy_env(proxy));
        }
    } else if let Some(cwd) = cwd.filter(|path| !path.trim().is_empty()) {
        program.current_dir(cwd);
    }
    program.envs(with.env.iter().cloned());
    if with.plugin.is_none() {
        // Match the legacy user-program launcher: an explicit connector
        // route wins over inherited or configured proxy variables. An empty
        // route inherits them. Keep plugin environment precedence unchanged.
        program.envs(wisp_tools::network::proxy_env(proxy));
    }
    program
}

pub(crate) async fn load(store: &Store) -> Vec<McpServer> {
    store
        .get_setting(SERVERS)
        .await
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default()
}

pub(crate) async fn save(store: &Store, servers: &[McpServer]) -> Result<()> {
    store
        .set_setting(SERVERS, &serde_json::to_string(servers)?)
        .await
}

struct Open {
    /// What the connection was made for; a change means a new one.
    server: McpServer,
    credentials: Credentials,
    client: Arc<McpClient>,
}

/// Connections to the user's servers, kept between turns so a program is
/// started once, not for every message.
#[derive(Default)]
pub struct Connections {
    open: tokio::sync::Mutex<HashMap<String, Open>>,
    /// Why a server gave no tools the last time it was asked.
    errors: std::sync::Mutex<HashMap<String, String>>,
    /// The route HTTP servers are reached over, as Settings names it.
    proxy: std::sync::RwLock<String>,
}

impl Connections {
    async fn connect(server: &McpServer, with: &Credentials, proxy: &str) -> Result<McpClient> {
        if let Some(error) = &with.failure {
            bail!("{error}");
        }
        let connecting = async {
            match &server.transport {
                McpTransport::Stdio { command, args, cwd } => {
                    let program = stdio_command(command, args, cwd.as_deref(), with, proxy);
                    McpClient::launch_with_command(program)
                        .await
                        .with_context(|| {
                            match cwd.as_deref().filter(|path| !path.trim().is_empty()) {
                                Some(cwd) => format!("Could not start {} in {cwd}", command.trim()),
                                None => format!("Could not start {}", command.trim()),
                            }
                        })
                }
                McpTransport::Http { url } => {
                    // A header of its own that says who you are wins over
                    // the token.
                    let named = with
                        .headers
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
                    let mut headers: Vec<_> = with
                        .token
                        .as_ref()
                        .filter(|_| !named)
                        .map(|token| ("Authorization".to_owned(), format!("Bearer {token}")))
                        .into_iter()
                        .collect();
                    headers.extend(with.headers.iter().cloned());
                    McpClient::connect_http_with_proxy(url.trim(), &headers, proxy)
                        .await
                        .with_context(|| format!("Could not reach {}", url.trim()))
                }
            }
        };
        match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
            Ok(client) => client,
            Err(_) => bail!("The server did not answer in time"),
        }
    }

    /// The connection to `server`, made now if there is none or if the
    /// server was changed since.
    pub(crate) async fn client(
        &self,
        server: &McpServer,
        credentials: Credentials,
    ) -> Result<Arc<McpClient>> {
        let mut open = self.open.lock().await;
        if let Some(existing) = open.get(&server.id) {
            if &existing.server == server
                && existing.credentials == credentials
                && existing.client.is_connected()
            {
                return Ok(existing.client.clone());
            }
        }
        if let Some(stale) = open.remove(&server.id) {
            let _ = stale.client.shutdown().await;
        }
        // A server's own route wins over the Network page's.
        let proxy = match server.proxy.trim() {
            "" => self.proxy.read().unwrap().clone(),
            own => own.to_owned(),
        };
        let client = Arc::new(Self::connect(server, &credentials, &proxy).await?);
        open.insert(
            server.id.clone(),
            Open {
                server: server.clone(),
                credentials,
                client: client.clone(),
            },
        );
        Ok(client)
    }

    /// Names the route for connections made from now on. Connections that
    /// are open keep theirs until they are closed.
    pub(crate) fn set_proxy(&self, proxy: &str) {
        *self.proxy.write().unwrap() = proxy.trim().to_owned();
    }

    pub(crate) async fn close(&self, id: &str) {
        let closed = self.open.lock().await.remove(id);
        if let Some(closed) = closed {
            let _ = closed.client.shutdown().await;
        }
        self.errors.lock().unwrap().remove(id);
    }

    pub(crate) async fn close_all(&self) {
        let all: Vec<_> = self.open.lock().await.drain().collect();
        for (_, open) in all {
            let _ = open.client.shutdown().await;
        }
    }

    pub(crate) fn error(&self, id: &str) -> Option<String> {
        self.errors.lock().unwrap().get(id).cloned()
    }

    /// The names of what `server` offers, connecting if need be.
    pub(crate) async fn list(
        &self,
        server: &McpServer,
        credentials: Credentials,
    ) -> Result<Vec<wisp_mcp::RemoteTool>> {
        let listed = async {
            let client = self.client(server, credentials).await?;
            let tools = tokio::time::timeout(CONNECT_TIMEOUT, client.tools_list())
                .await
                .map_err(|_| anyhow::anyhow!("The server did not list its tools in time"))??;
            Ok::<_, anyhow::Error>((client, tools))
        }
        .await;
        let mut errors = self.errors.lock().unwrap();
        match listed {
            Ok((_, tools)) => {
                errors.remove(&server.id);
                Ok(tools)
            }
            Err(error) => {
                errors.insert(server.id.clone(), format!("{error:#}"));
                Err(error)
            }
        }
    }

    /// The tools the enabled servers give a turn. Each asks before it runs:
    /// what a server the user added does is not known to Wisp. A server
    /// that fails is skipped. With a decision model, a Cua Driver server
    /// also gives `desktop_autopilot`, which drives it step by step with
    /// that model, as in the WebView; it asks before it runs too.
    pub(crate) async fn tools(
        &self,
        servers: &[McpServer],
        credentials: impl Fn(&str) -> Credentials,
        decision: Option<wisp_llm::systemone::DecisionModel>,
    ) -> Vec<Box<dyn wisp_tools::Tool>> {
        let mut tools: Vec<Box<dyn wisp_tools::Tool>> = Vec::new();
        for server in servers.iter().filter(|server| server.enabled) {
            let secret = credentials(&server.id);
            let Ok(listed) = self.list(server, secret.clone()).await else {
                continue;
            };
            let Ok(client) = self.client(server, secret).await else {
                continue;
            };
            let catalog = Arc::new(listed.clone());
            let pilot = autopilot(&tools, &catalog, &client, decision.clone());
            for tool in listed {
                if !tool.visible_to_model() {
                    continue;
                }
                let name = server.tool_name(&tool.name);
                tools.push(Box::new(
                    McpTool::with_catalog_requiring_approval(
                        tool,
                        client.clone(),
                        server.id.clone(),
                        catalog.clone(),
                    )
                    .renamed(name),
                ));
            }
            tools.extend(pilot);
        }
        tools
    }
}

/// `desktop_autopilot` for a server whose tools are Cua Driver's, when a
/// decision model is set and no server gave it yet.
fn autopilot(
    given: &[Box<dyn wisp_tools::Tool>],
    catalog: &[wisp_mcp::RemoteTool],
    client: &Arc<wisp_mcp::McpClient>,
    decision: Option<wisp_llm::systemone::DecisionModel>,
) -> Option<Box<dyn wisp_tools::Tool>> {
    if given
        .iter()
        .any(|tool| tool.name() == wisp_mcp::desktop_autopilot::NAME)
    {
        return None;
    }
    wisp_mcp::desktop_autopilot::DesktopAutopilot::for_catalog(
        catalog,
        client.clone(),
        decision,
        true,
    )
    .map(|pilot| Box::new(pilot) as Box<dyn wisp_tools::Tool>)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(name: &str, transport: McpTransport) -> McpServer {
        McpServer {
            oauth: false,
            id: "s".into(),
            name: name.into(),
            enabled: true,
            transport,
            env: vec![],
            headers: vec![],
            proxy: String::new(),
        }
    }

    #[test]
    fn names_and_values_are_ones_a_program_and_a_server_take() {
        assert!(valid_env_name("LAB_API_TOKEN") && valid_env_name("_x1"));
        for wrong in ["", "1ST", "LAB-TOKEN", "A B"] {
            assert!(!valid_env_name(wrong), "{wrong}");
        }
        assert!(valid_header_name("X-Api-Key") && valid_header_name("Authorization"));
        assert!(!valid_header_name("X Api") && !valid_header_name("X:Y"));
        assert!(valid_value("abc def") && !valid_value("line\nbreak"));
    }

    fn http(url: &str) -> McpTransport {
        McpTransport::Http { url: url.into() }
    }

    #[test]
    fn tool_names_are_safe_for_every_provider() {
        let lab = server("Lab Notebook (v2)", http("https://x"));
        assert_eq!(lab.slug(), "lab_notebook__v2");
        assert_eq!(
            lab.tool_name("search.entries"),
            "lab_notebook__v2__search_entries"
        );
        // Never longer than the strictest provider allows.
        let long = lab.tool_name(&"x".repeat(100));
        assert_eq!(long.chars().count(), NAME_LIMIT);
        assert!(long.starts_with("lab_notebook__v2__"));
        // A name with nothing usable in it still names a server.
        assert_eq!(server("实验室", http("https://x")).slug(), "server");
        assert_eq!(server(&"a".repeat(50), http("https://x")).slug().len(), 24);
    }

    #[test]
    fn a_server_must_be_named_and_reachable_as_written() {
        assert!(server("Lab", http("https://mcp.example/"))
            .validate()
            .is_ok());
        assert!(server("Lab", http("http://127.0.0.1:8000/mcp"))
            .validate()
            .is_ok());
        let stdio = |command: &str| McpTransport::Stdio {
            command: command.into(),
            args: vec![],
            cwd: None,
        };
        assert!(server("Lab", stdio("uvx")).validate().is_ok());
        for wrong in [
            server(" ", http("https://x")),
            server(&"n".repeat(61), http("https://x")),
            server("Lab", http("mcp.example")),
            server("Lab", http("ftp://x")),
            server("Lab", stdio("  ")),
        ] {
            assert!(wrong.validate().is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn stdio_connector_routes_override_proxy_variables_without_changing_cwd_or_keys() {
        let credentials = Credentials {
            env: vec![
                ("HTTPS_PROXY".into(), "http://old.invalid:8080".into()),
                ("NO_PROXY".into(), "*".into()),
                ("LAB_TOKEN".into(), "fake-keyring-value".into()),
            ],
            ..Default::default()
        };
        for route in [
            "",
            "none",
            "http://proxy.invalid:7890",
            "socks5://proxy.invalid:1080",
        ] {
            let command = stdio_command("python", &[], Some("lab folder"), &credentials, route);
            let get = |name: &str| {
                command
                    .as_std()
                    .get_envs()
                    .find(|(key, _)| {
                        if cfg!(windows) {
                            key.eq_ignore_ascii_case(name)
                        } else {
                            *key == name
                        }
                    })
                    .and_then(|(_, value)| value)
                    .map(|value| value.to_string_lossy().into_owned())
            };
            assert_eq!(
                command.as_std().get_current_dir(),
                Some(std::path::Path::new("lab folder"))
            );
            assert_eq!(get("LAB_TOKEN").as_deref(), Some("fake-keyring-value"));
            if route.is_empty() {
                assert_eq!(
                    get("HTTPS_PROXY").as_deref(),
                    Some("http://old.invalid:8080")
                );
                assert_eq!(get("NO_PROXY").as_deref(), Some("*"));
            } else {
                for key in [
                    "http_proxy",
                    "https_proxy",
                    "all_proxy",
                    "HTTP_PROXY",
                    "HTTPS_PROXY",
                    "ALL_PROXY",
                ] {
                    assert_eq!(
                        get(key).as_deref(),
                        Some(if route == "none" { "" } else { route })
                    );
                }
                for key in ["NO_PROXY", "no_proxy"] {
                    assert_eq!(
                        get(key).as_deref(),
                        Some(if route == "none" { "*" } else { "" })
                    );
                }
            }
        }
        let plugin = Credentials {
            plugin: Some(("plugin folder".into(), "plugin root".into())),
            ..credentials
        };
        let command = stdio_command("python", &[], None, &plugin, "http://proxy.invalid:7890");
        assert!(command
            .as_std()
            .get_envs()
            .any(|(key, value)| key.eq_ignore_ascii_case("HTTPS_PROXY")
                && value == Some(std::ffi::OsStr::new("http://old.invalid:8080"))));
    }

    #[test]
    fn mcp_working_directory_reaches_the_command_and_plugins_keep_their_own_folder() {
        let credentials = Credentials {
            env: vec![("LAB_TOKEN".into(), "fake-keyring-value".into())],
            ..Default::default()
        };
        for directory in [
            None,
            Some(""),
            Some(" "),
            Some("C:\\Lab One\\MCP"),
            Some("/lab one/mcp"),
            Some("./relative folder"),
        ] {
            let command =
                stdio_command("python", &["server.py".into()], directory, &credentials, "");
            let expected = directory
                .filter(|path| !path.trim().is_empty())
                .map(std::path::Path::new);
            assert_eq!(command.as_std().get_current_dir(), expected);
            assert_eq!(
                command.as_std().get_args().collect::<Vec<_>>(),
                ["server.py"]
            );
            assert!(command
                .as_std()
                .get_envs()
                .any(|(key, value)| key == "LAB_TOKEN"
                    && value == Some(std::ffi::OsStr::new("fake-keyring-value"))));
        }
        let plugin = Credentials {
            plugin: Some(("plugin cwd".into(), "plugin root".into())),
            ..credentials
        };
        let command = stdio_command("python", &[], Some("user cwd"), &plugin, "");
        assert_eq!(
            command.as_std().get_current_dir(),
            Some(std::path::Path::new("plugin cwd"))
        );
        assert!(command
            .as_std()
            .get_envs()
            .any(|(key, value)| key == "WISP_PLUGIN_ROOT"
                && value == Some(std::ffi::OsStr::new("plugin root"))));
    }

    #[tokio::test]
    async fn mcp_working_directory_is_used_by_a_local_child_and_missing_folder_has_no_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("lab folder with spaces");
        std::fs::create_dir(&folder).unwrap();
        #[cfg(windows)]
        let (program, args) = (
            std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()),
            vec!["/D".into(), "/C".into(), "cd".into()],
        );
        #[cfg(not(windows))]
        let (program, args) = ("/bin/pwd".to_owned(), Vec::<String>::new());
        let mut command = stdio_command(
            &program,
            &args,
            folder.to_str(),
            &Credentials::default(),
            "",
        );
        wisp_tools::process::hide_console_async(&mut command);
        let output = command.output().await.unwrap();
        assert!(output.status.success());
        let actual = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            std::fs::canonicalize(actual.trim()).unwrap(),
            std::fs::canonicalize(&folder).unwrap()
        );
        let missing = temp.path().join("missing folder");
        let mut command = stdio_command(
            &program,
            &args,
            missing.to_str(),
            &Credentials::default(),
            "",
        );
        wisp_tools::process::hide_console_async(&mut command);
        assert!(command.output().await.is_err());
    }

    #[test]
    fn mcp_working_directory_validation_and_connection_identity_include_the_folder() {
        let base = server(
            "Lab",
            McpTransport::Stdio {
                command: "python".into(),
                args: vec![],
                cwd: Some("/lab one".into()),
            },
        );
        assert!(base.validate().is_ok());
        let mut changed = base.clone();
        if let McpTransport::Stdio { cwd, .. } = &mut changed.transport {
            *cwd = Some("/lab two".into());
        }
        assert_ne!(base, changed);
        for bad in [
            "/bad\0folder".to_owned(),
            "/bad\nfolder".into(),
            "x".repeat(8193),
        ] {
            if let McpTransport::Stdio { cwd, .. } = &mut changed.transport {
                *cwd = Some(bad);
            }
            assert!(changed.validate().is_err());
        }
    }

    #[test]
    fn the_saved_form_does_not_change_shape() {
        let saved = serde_json::to_value(server(
            "Lab",
            McpTransport::Stdio {
                command: "uvx".into(),
                args: vec!["lab-mcp".into()],
                cwd: None,
            },
        ))
        .unwrap();
        assert_eq!(
            saved,
            serde_json::json!({
                "id": "s", "name": "Lab", "enabled": true, "oauth": false,
                "transport": {"kind": "stdio", "command": "uvx", "args": ["lab-mcp"]}
            })
        );
        let read: McpServer = serde_json::from_value(serde_json::json!({
            "id": "h", "name": "Web", "enabled": false,
            "transport": {"kind": "http", "url": "https://mcp.example/"}
        }))
        .unwrap();
        assert_eq!(read.transport, http("https://mcp.example/"));
    }
}
