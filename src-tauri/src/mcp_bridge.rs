//! Stdio MCP bridge exposed to external ACP agents.
//!
//! The bridge intentionally exposes Wisp's scientific capabilities (skills,
//! bundled bio MCP, custom MCP, run contexts) without forwarding Wisp's generic
//! shell/edit/read tools. Local runners already have their own filesystem tools;
//! this process is only for Wisp-native capabilities and policy/config reuse.

use crate::{
    bio_domains, load_disabled_connectors, load_disabled_skills, load_enabled_skill_names,
    load_mcp_connections, load_skill_index, load_skill_tags, run_context, ActiveProject,
};
use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use wisp_skills::{list_resources, SkillIndex, SkillSource};
use wisp_store::Store;
use wisp_tools::{Approval, Tool, ToolEnv, ToolEvent, ToolResult};

const DEFAULT_TOOL_SEARCH_LIMIT: usize = 5;
const MAX_TOOL_SEARCH_LIMIT: usize = 10;
const MAX_TOOL_DESCRIPTION_CHARS: usize = 2_048;

#[derive(Debug, Clone)]
pub(crate) struct BridgeConfig {
    pub(crate) app_data: PathBuf,
    pub(crate) project_root: PathBuf,
    pub(crate) resource_root: Option<PathBuf>,
    pub(crate) project_id: String,
    pub(crate) frame_id: Option<String>,
    pub(crate) allowed_tools: Option<HashSet<String>>,
}

#[derive(Debug, Deserialize)]
struct JsonRpcIn {
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Clone)]
enum Route {
    NativeBio {
        connector_id: String,
        client: Arc<wisp_bio::NativeBio>,
        remote_name: String,
        description: String,
        input_schema: Value,
    },
    Custom {
        connector_id: String,
        client: Arc<wisp_mcp::McpClient>,
        remote_name: String,
        description: String,
        input_schema: Value,
    },
}

#[derive(Clone)]
struct BridgeServer {
    cfg: BridgeConfig,
    store: Store,
    memory: Arc<wisp_core::MemoryManager>,
    run_manager: run_context::RunManager,
    runtime_manager: wisp_runtime::RuntimeManager,
    skills: Arc<SkillIndex>,
    routes: HashMap<String, Route>,
    bundled_bio_tools_loaded: bool,
    custom_mcp_tools_loaded: bool,
}

impl BridgeServer {
    async fn new(cfg: BridgeConfig) -> Result<Self> {
        if let Some(root) = &cfg.resource_root {
            wisp_paths::set_resource_root(root.clone());
        }
        std::fs::create_dir_all(&cfg.app_data).ok();
        let store = Store::open(&cfg.app_data.join("wisp.sqlite"))
            .await
            .context("open Wisp store for MCP bridge")?;
        crate::network::restore(&store)
            .await
            .map_err(anyhow::Error::msg)?;
        let run_manager = run_context::RunManager::new();
        run_manager
            .recover(&store)
            .await
            .map_err(anyhow::Error::msg)?;
        let runtime_manager = wisp_runtime::RuntimeManager::new(Arc::new(
            crate::runtime_launcher::TauriRuntimeLauncher::new(
                store.clone(),
                cfg.app_data.clone(),
                crate::kernel_worker_path(),
                crate::r_kernel_worker_path(),
                vec![],
            ),
        ));
        let host = load_skill_index(&cfg.project_root);
        let plugin_paths = crate::plugins::enabled_plugin_manifests(&store, &cfg.project_id)
            .await
            .into_iter()
            .flat_map(|(installation, manifest)| {
                manifest.skill_paths(Path::new(&installation.install_root))
            })
            .collect::<Vec<_>>();
        let plugin_sources = plugin_paths
            .into_iter()
            .map(|path| (path, SkillSource::Plugin))
            .collect::<Vec<_>>();
        let plugins = SkillIndex::load_scoped(&plugin_sources);
        let always_enabled = plugins
            .all()
            .iter()
            .filter(|skill| host.get(&skill.name).is_none())
            .map(|skill| skill.name.clone())
            .collect();
        let raw = host.merged_preserving_self(&plugins);
        let project_skills = filter_skills(&store, &cfg.project_id, raw, &always_enabled).await;
        let skills = match &cfg.allowed_tools {
            Some(allowed) => {
                let names = allowed
                    .iter()
                    .filter_map(|token| crate::delegation_resources::skill_from_token(token))
                    .map(str::to_string)
                    .collect::<HashSet<_>>();
                Arc::new(project_skills.filtered_by_names(Some(&names)))
            }
            None => Arc::new(project_skills),
        };
        let memory = Arc::new(wisp_core::MemoryManager::new(&cfg.project_root));
        Ok(Self {
            cfg,
            store,
            memory,
            run_manager,
            runtime_manager,
            skills,
            routes: HashMap::new(),
            bundled_bio_tools_loaded: false,
            custom_mcp_tools_loaded: false,
        })
    }

    async fn handle(&mut self, req: JsonRpcIn) -> Option<Value> {
        let id = req.id?;
        let result = match req.method.as_str() {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "wisp_bridge", "version": env!("CARGO_PKG_VERSION") }
            })),
            "tools/list" => self.tools_list().await,
            "tools/call" => self.tools_call(req.params.unwrap_or_default()).await,
            _ => Err(anyhow!("unknown MCP method '{}'", req.method)),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(e) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32000, "message": e.to_string() }
            }),
        })
    }

    async fn tools_list(&mut self) -> Result<Value> {
        let mut tools = vec![
            get_capabilities_tool_schema(),
            json!({
                "name": "wisp_list_skills",
                "description": "List skills currently available from the active Wisp project/profile.",
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            }),
            json!({
                "name": "wisp_use_skill",
                "description": "Load a Wisp skill's SKILL.md guidance plus script/reference file paths.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "name": { "type": "string", "description": "Wisp skill name" } },
                    "required": ["name"]
                }
            }),
            search_tools_tool_schema(),
            use_tool_tool_schema(),
            search_memory_tool_schema(),
            list_artifacts_tool_schema(),
            get_research_graph_tool_schema(),
            list_execution_contexts_tool_schema(),
            run_in_context_tool_schema(),
            get_run_tool_schema(),
            monitor_run_tool_schema(),
            cancel_run_tool_schema(),
        ];
        if self.cfg.frame_id.is_some() {
            tools.push(ask_user_tool_schema());
        }
        if let Some(frame_id) = self.cfg.frame_id.as_deref() {
            // Delegation is always available to a conversation-bound bridge,
            // except inside a workflow child, which only has nested capacity.
            let session_enabled =
                !crate::delegation_tool::is_delegated_child_frame(&self.store, frame_id).await;
            let nested_enabled =
                crate::delegation_tool::nested_delegation_available(&self.store, frame_id).await;
            let nested_result_access =
                crate::delegation_tool::nested_result_access_available(&self.store, frame_id).await;
            if session_enabled || nested_enabled {
                tools.push(
                    delegate_tasks_tool_schema(
                        &self.store,
                        &self.active_project(),
                        frame_id,
                        &self.cfg.app_data,
                    )
                    .await?,
                );
            }
            if session_enabled || nested_result_access {
                tools.push(get_delegated_result_tool_schema());
            }
        }
        if !self.allowed_connectors().is_empty() {
            self.ensure_remote_tools().await?;
            tools.extend(self.route_tools());
        }
        if self.cfg.allowed_tools.is_some() {
            tools.retain(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| self.tool_authorized(name))
            });
        }
        Ok(json!({ "tools": tools }))
    }

    fn active_project(&self) -> ActiveProject {
        ActiveProject {
            id: self.cfg.project_id.clone(),
            root: self.cfg.project_root.clone(),
            skills: self.skills.clone(),
            memory: Arc::new(wisp_core::MemoryManager::new(&self.cfg.project_root)),
        }
    }

    fn allowed_connectors(&self) -> HashSet<String> {
        self.cfg
            .allowed_tools
            .as_ref()
            .into_iter()
            .flatten()
            .filter_map(|token| crate::delegation_resources::connector_from_token(token))
            .map(str::to_string)
            .collect()
    }

    fn has_skill_grant(&self) -> bool {
        self.cfg.allowed_tools.as_ref().is_some_and(|allowed| {
            allowed
                .iter()
                .any(|token| crate::delegation_resources::skill_from_token(token).is_some())
        })
    }

    fn tool_authorized(&self, name: &str) -> bool {
        self.cfg.allowed_tools.as_ref().is_none_or(|allowed| {
            allowed.contains(name)
                || (matches!(name, "wisp_list_skills" | "wisp_use_skill") && self.has_skill_grant())
                || self.routes.get(name).is_some_and(|route| {
                    let connector_id = match route {
                        Route::Custom { connector_id, .. }
                        | Route::NativeBio { connector_id, .. } => connector_id,
                    };
                    self.allowed_connectors().contains(connector_id)
                })
        })
    }

    async fn tools_call(&mut self, params: Value) -> Result<Value> {
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("tools/call missing name"))?;
        if !is_builtin_tool(name) && !self.allowed_connectors().is_empty() {
            self.ensure_remote_tools().await?;
        }
        if !self.tool_authorized(name) {
            return Err(anyhow!(
                "MCP tool '{name}' is outside this Agent's capability grant"
            ));
        }
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let (text, is_error) = match name {
            "wisp_get_capabilities" => (self.capabilities_text().await?, false),
            "wisp_list_skills" => (self.list_skills_text(), false),
            "wisp_use_skill" => match self.use_skill_text(&args) {
                Ok(s) => (s, false),
                Err(e) => (e.to_string(), true),
            },
            "wisp_search_tools" => match self.search_tools_text(&args).await {
                Ok(s) => (s, false),
                Err(e) => (e.to_string(), true),
            },
            "wisp_use_tool" => {
                let Some(tool_name) = args.get("tool_name").and_then(Value::as_str) else {
                    return Ok(tool_call_result(
                        "missing required argument 'tool_name'",
                        true,
                    ));
                };
                let Some(tool_input) = args.get("tool_input").filter(|value| value.is_object())
                else {
                    return Ok(tool_call_result("'tool_input' must be a JSON object", true));
                };
                return match self.call_remote_tool(tool_name, tool_input).await {
                    Ok(result) => Ok(result),
                    Err(error) => Ok(tool_call_result(error.to_string(), true)),
                };
            }
            "wisp_search_memory" => match self.search_memory_text(&args) {
                Ok(s) => (s, false),
                Err(e) => (e.to_string(), true),
            },
            "wisp_list_artifacts" => match self.list_artifacts_text(&args).await {
                Ok(s) => (s, false),
                Err(e) => (e.to_string(), true),
            },
            "wisp_get_research_graph" => match self.research_graph_text().await {
                Ok(s) => (s, false),
                Err(e) => (e.to_string(), true),
            },
            "wisp_list_execution_contexts" => match self.execution_contexts_text().await {
                Ok(s) => (s, false),
                Err(e) => (e.to_string(), true),
            },
            "wisp_run_in_context" => {
                let result = self.run_in_context(&args).await;
                (result.content, !result.success)
            }
            "wisp_get_run" => {
                let result = self.get_run(&args).await;
                (result.content, !result.success)
            }
            "wisp_monitor_run" => {
                let result = self.monitor_run(&args).await;
                (result.content, !result.success)
            }
            "wisp_cancel_run" => {
                let result = self.cancel_run(&args).await;
                (result.content, !result.success)
            }
            "wisp_delegate_tasks" => {
                let Some(frame_id) = self.cfg.frame_id.as_deref() else {
                    return Err(anyhow!("delegation requires a conversation frame"));
                };
                let project = self.active_project();
                let tool = crate::delegation_tool::DelegateTasksTool::new(
                    self.store.clone(),
                    project,
                    frame_id,
                    self.run_manager.clone(),
                    self.runtime_manager.clone(),
                    self.cfg.app_data.clone(),
                )
                .await
                .map_err(anyhow::Error::msg)?;
                let result = tool
                    .run(
                        &args,
                        &BridgeToolEnv {
                            project_root: self.cfg.project_root.clone(),
                        },
                    )
                    .await;
                (result.content, !result.success)
            }
            "ask_user" => {
                let Some(frame_id) = self.cfg.frame_id.as_deref() else {
                    return Err(anyhow!("ask_user requires a conversation frame"));
                };
                match self.ask_user(frame_id, &args).await {
                    Ok(answer) => (answer, false),
                    Err(e) => (e.to_string(), true),
                }
            }
            "wisp_get_delegated_result" => {
                let Some(frame_id) = self.cfg.frame_id.as_deref() else {
                    return Err(anyhow!("delegation requires a conversation frame"));
                };
                let tool = crate::delegation_tool::GetDelegatedResultTool::new(
                    self.store.clone(),
                    self.cfg.project_id.clone(),
                    frame_id,
                );
                let result = tool
                    .run(
                        &args,
                        &BridgeToolEnv {
                            project_root: self.cfg.project_root.clone(),
                        },
                    )
                    .await;
                (result.content, !result.success)
            }
            other => return self.call_remote_tool(other, &args).await,
        };
        Ok(tool_call_result(text, is_error))
    }

    async fn ensure_remote_tools(&mut self) -> Result<()> {
        if !self.bundled_bio_tools_loaded {
            if std::env::var("WISP_MCP_COMMAND").is_err() {
                let package = std::env::var("WISP_MCP_PKG").unwrap_or_else(|_| "mcp_bio".into());
                if !wisp_bio::selected_by_package(&package) {
                    return Err(anyhow!("Unknown native bio package: {package}"));
                }
            }
            self.bundled_bio_tools_loaded = true;
            self.register_bundled_bio_tools().await;
        }
        if !self.custom_mcp_tools_loaded {
            self.custom_mcp_tools_loaded = true;
            self.register_custom_mcp_tools().await;
        }
        Ok(())
    }

    async fn register_bundled_bio_tools(&mut self) {
        if std::env::var("WISP_MCP_COMMAND").is_ok() {
            let allowed = self.allowed_connectors();
            if self.cfg.allowed_tools.is_some() && !allowed.contains("dev-mcp") {
                return;
            }
            let Ok(client) =
                crate::mcp_broker::proxy_client(crate::BUNDLED_DEV_MCP_CONNECTOR_ID).await
            else {
                return;
            };
            let client = Arc::new(client);
            let Ok(tools) = client.tools_list().await else {
                return;
            };
            for tool in tools {
                if tool.name.is_empty() || !tool.visible_to_model() {
                    continue;
                }
                let exposed = format!("wisp_custom_dev_mcp__{}", sanitize_tool_part(&tool.name));
                if self.is_reserved(&exposed) {
                    continue;
                }
                self.routes.insert(
                    exposed,
                    Route::Custom {
                        connector_id: "dev-mcp".into(),
                        client: client.clone(),
                        remote_name: tool.name,
                        description: tool.description,
                        input_schema: tool.input_schema,
                    },
                );
            }
            return;
        }
        let disabled = load_disabled_connectors(&self.store).await;
        let domains = bio_domains();
        let allowed = self.allowed_connectors();
        let blocked = |slug: &str| {
            disabled.contains(slug) || (self.cfg.allowed_tools.is_some() && !allowed.contains(slug))
        };
        let all_off = if self.cfg.allowed_tools.is_some() {
            domains.is_empty() || domains.iter().all(|domain| blocked(&domain.slug))
        } else {
            !domains.is_empty() && domains.iter().all(|domain| blocked(&domain.slug))
        };
        if all_off {
            return;
        }
        let mut skip: HashSet<String> = domains
            .iter()
            .filter(|d| blocked(&d.slug))
            .flat_map(|d| d.tools.iter().cloned())
            .collect();
        let pkg = std::env::var("WISP_MCP_PKG").unwrap_or_else(|_| "mcp_bio".into());
        self.register_native_bio_tools(&pkg, &mut skip);
    }

    fn register_native_bio_tools(&mut self, package: &str, skip: &mut HashSet<String>) {
        if !wisp_bio::selected_by_package(package) {
            return;
        }
        let catalog = wisp_bio::catalog();
        let enabled: Vec<_> = catalog
            .iter()
            .filter(|(domain, schema)| {
                wisp_bio::package_selects(package, domain) && !skip.contains(&schema.function.name)
            })
            .collect();
        if !enabled.is_empty() {
            match wisp_bio::NativeBio::with_proxy(
                &crate::models::service_env(),
                &crate::network::mcp_proxy(),
            ) {
                Ok(client) => {
                    let client = Arc::new(client);
                    for (domain, schema) in enabled {
                        let tool = &schema.function;
                        if !self.is_reserved(&tool.name) {
                            self.routes.insert(
                                tool.name.clone(),
                                Route::NativeBio {
                                    connector_id: (*domain).into(),
                                    client: client.clone(),
                                    remote_name: tool.name.clone(),
                                    description: tool.description.clone(),
                                    input_schema: tool.parameters.clone(),
                                },
                            );
                        }
                    }
                }
                Err(error) => tracing::warn!("native bio unavailable: {error}"),
            }
        }
        // A failed or disabled native operation never falls back to Python.
        skip.extend(catalog.into_iter().filter_map(|(domain, schema)| {
            wisp_bio::package_selects(package, domain).then_some(schema.function.name)
        }));
    }

    async fn register_custom_mcp_tools(&mut self) {
        let conns = load_mcp_connections(&self.store)
            .await
            .into_iter()
            .filter(|c| c.enabled)
            .filter(|connection| {
                let allowed = self.allowed_connectors();
                self.cfg.allowed_tools.is_none() || allowed.contains(&connection.id)
            })
            .collect::<Vec<_>>();
        for conn in conns {
            let Ok(client) = crate::mcp_broker::proxy_client(&conn.id).await else {
                continue;
            };
            let client = Arc::new(client);
            let Ok(tools) = client.tools_list().await else {
                continue;
            };
            let prefix = format!("wisp_custom_{}__", sanitize_tool_part(&conn.id));
            for tool in tools {
                if tool.name.is_empty() || !tool.visible_to_model() {
                    continue;
                }
                let exposed = format!("{prefix}{}", sanitize_tool_part(&tool.name));
                if self.is_reserved(&exposed) {
                    continue;
                }
                self.routes.insert(
                    exposed,
                    Route::Custom {
                        connector_id: conn.id.clone(),
                        client: client.clone(),
                        remote_name: tool.name,
                        description: tool.description,
                        input_schema: tool.input_schema,
                    },
                );
            }
        }
        let (launches, _) =
            crate::plugins::enabled_plugin_mcp_launches(&self.store, &self.cfg.project_id).await;
        let allowed = self.allowed_connectors();
        let restricted = self.cfg.allowed_tools.is_some();
        for launch in launches {
            if restricted && !allowed.contains(&launch.connector_id) {
                continue;
            }
            let connector_id = launch.connector_id.clone();
            let Ok(client) = crate::mcp_broker::proxy_client(&launch.connector_id).await else {
                continue;
            };
            let client = Arc::new(client);
            let Ok(tools) = client.tools_list().await else {
                continue;
            };
            let prefix = format!("wisp_custom_{}__", sanitize_tool_part(&connector_id));
            for tool in tools {
                if tool.name.is_empty() || !tool.visible_to_model() {
                    continue;
                }
                let exposed = format!("{prefix}{}", sanitize_tool_part(&tool.name));
                if self.is_reserved(&exposed) {
                    continue;
                }
                self.routes.insert(
                    exposed,
                    Route::Custom {
                        connector_id: connector_id.clone(),
                        client: client.clone(),
                        remote_name: tool.name,
                        description: tool.description,
                        input_schema: tool.input_schema,
                    },
                );
            }
        }
    }

    fn route_tools(&self) -> Vec<Value> {
        self.routes
            .iter()
            .map(|(name, route)| {
                let (desc, input_schema) = match route {
                    Route::NativeBio {
                        remote_name,
                        description,
                        input_schema,
                        ..
                    }
                    | Route::Custom {
                        remote_name,
                        description,
                        input_schema,
                        ..
                    } => (
                        if description.trim().is_empty() {
                            format!("Custom Wisp MCP tool `{remote_name}`.")
                        } else {
                            description.clone()
                        },
                        input_schema.clone(),
                    ),
                };
                json!({
                    "name": name,
                    "description": desc,
                    "inputSchema": input_schema
                })
            })
            .collect()
    }

    async fn search_tools_text(&mut self, args: &Value) -> Result<String> {
        self.ensure_remote_tools().await?;
        search_tool_catalog(self.route_tools(), args)
    }

    async fn call_remote_tool(&mut self, name: &str, args: &Value) -> Result<Value> {
        self.ensure_remote_tools().await?;
        let route = self
            .routes
            .get(name)
            .cloned()
            .ok_or_else(|| anyhow!("unknown Wisp bridge tool '{name}'"))?;
        let (client, remote_name) = match route {
            Route::NativeBio {
                client,
                remote_name,
                ..
            } => {
                return Ok(match client.call(&remote_name, args).await {
                    Ok(value) => tool_call_result(value.to_string(), false),
                    Err(error) => tool_call_result(error.to_string(), true),
                });
            }
            Route::Custom {
                client,
                remote_name,
                ..
            } => (client, remote_name),
        };
        Ok(match client.tool_call_rich(&remote_name, args).await {
            // Host-to-host transport: preserve the MCP envelope, including
            // isError, images, structuredContent and App-only metadata. The
            // receiving host is responsible for its own model projection.
            Ok(result) => serde_json::to_value(result)?,
            Err(error) => tool_call_result(error.to_string(), true),
        })
    }

    fn is_reserved(&self, name: &str) -> bool {
        is_builtin_tool(name) || self.routes.contains_key(name)
    }

    fn list_skills_text(&self) -> String {
        if self.skills.is_empty() {
            return "No Wisp skills are currently available. If this is a portable build, verify the skills/ resource directory is next to wisp-tauri.exe.".into();
        }
        self.skills
            .all()
            .iter()
            .map(|s| format!("- {}: {}", s.name, s.description))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn use_skill_text(&self, args: &Value) -> Result<String> {
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument 'name'"))?;
        let Some(skill) = self.skills.get(name) else {
            return Err(anyhow!("skill '{name}' not found"));
        };
        let mut out = format!("# Skill: {}\n{}\n", skill.name, skill.body);
        let (scripts, refs) = list_resources(skill);
        if !scripts.is_empty() {
            out.push_str("\n## Scripts\n");
            for p in &scripts {
                out.push_str(p);
                out.push('\n');
            }
        }
        if !refs.is_empty() {
            out.push_str("\n## References\n");
            for p in &refs {
                out.push_str(p);
                out.push('\n');
            }
        }
        Ok(out)
    }

    async fn capabilities_text(&self) -> Result<String> {
        let (delegation_enabled, result_access) = match self.cfg.frame_id.as_deref() {
            Some(frame_id) => {
                let session =
                    !crate::delegation_tool::is_delegated_child_frame(&self.store, frame_id).await;
                let nested =
                    crate::delegation_tool::nested_delegation_available(&self.store, frame_id)
                        .await;
                let nested_result =
                    crate::delegation_tool::nested_result_access_available(&self.store, frame_id)
                        .await;
                (session || nested, session || nested_result)
            }
            None => (false, false),
        };
        pretty_json(&json!({
            "schemaVersion": 1,
            "projectId": self.cfg.project_id,
            "frameId": self.cfg.frame_id,
            "actor": "acp_agent",
            "scope": "active_project",
            "capabilities": [
                { "name": "skills.read", "allowed": true, "tools": ["wisp_list_skills", "wisp_use_skill"] },
                { "name": "memory.read", "allowed": true, "tools": ["wisp_search_memory"] },
                { "name": "artifacts.read", "allowed": true, "tools": ["wisp_list_artifacts"] },
                { "name": "research_graph.read", "allowed": true, "tools": ["wisp_get_research_graph"] },
                { "name": "execution_contexts.read", "allowed": true, "tools": ["wisp_list_execution_contexts"] },
                { "name": "runs.read", "allowed": true, "tools": ["wisp_get_run", "wisp_monitor_run"] },
                {
                    "name": "runs.execute",
                    "allowed": true,
                    "tools": ["wisp_run_in_context", "wisp_cancel_run"],
                    "policy": "non_interactive; dangerous commands requiring confirmation are denied"
                },
                {
                    "name": "scientific_mcp",
                    "allowed": true,
                    "tools": ["wisp_search_tools", "wisp_use_tool"],
                    "discovery": "wisp_search_tools"
                },
                {
                    "name": "harness.write",
                    "allowed": false,
                    "reason": "Memory, artifact, graph, and persistent runtime writes require an approval broker and are not exposed by this bridge."
                },
                {
                    "name": "delegation.inline",
                    "allowed": delegation_enabled || result_access,
                    "tools": match (delegation_enabled, result_access) {
                        (true, true) => vec!["wisp_delegate_tasks", "wisp_get_delegated_result"],
                        (true, false) => vec!["wisp_delegate_tasks"],
                        (false, true) => vec!["wisp_get_delegated_result"],
                        (false, false) => vec![],
                    },
                    "policy": "bounded Native child Agents; read-only batches run inline; any requested approval is denied by this non-interactive bridge"
                }
            ]
        }))
    }

    fn search_memory_text(&self, args: &Value) -> Result<String> {
        let request: wisp_core::MemorySearchRequest =
            serde_json::from_value(args.clone()).context("invalid memory search request")?;
        let response = self.memory.search(&request).map_err(anyhow::Error::msg)?;
        pretty_json(&json!(response))
    }

    async fn list_artifacts_text(&self, args: &Value) -> Result<String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let limit = bounded_i64(args, "limit", 20, 1, 50);
        let rows = self
            .store
            .search_project_artifacts(&self.cfg.project_id, query, limit)
            .await?;
        let artifacts = rows
            .into_iter()
            .map(|(id, filename, content_type, storage_path, created_at)| {
                json!({
                    "id": id,
                    "filename": filename,
                    "contentType": content_type,
                    "storagePath": storage_path,
                    "createdAt": created_at
                })
            })
            .collect::<Vec<_>>();
        pretty_json(&json!({
            "projectId": self.cfg.project_id,
            "query": query,
            "artifacts": artifacts
        }))
    }

    async fn research_graph_text(&self) -> Result<String> {
        let graph = self.store.research_graph(&self.cfg.project_id).await?;
        pretty_json(&json!({
            "projectId": self.cfg.project_id,
            "graph": graph
        }))
    }

    async fn execution_contexts_text(&self) -> Result<String> {
        let mut contexts = self.store.list_execution_contexts().await?;
        if self.cfg.allowed_tools.is_some() {
            let selected = match self.cfg.frame_id.as_deref() {
                Some(frame_id) => self
                    .store
                    .list_session_execution_context_ids(frame_id)
                    .await?
                    .into_iter()
                    .collect::<HashSet<_>>(),
                None => HashSet::new(),
            };
            contexts.retain(|context| {
                context.kind == wisp_store::ExecutionContextKind::Local
                    || selected.contains(&context.id)
            });
        }
        let contexts = contexts
            .into_iter()
            .map(|context| {
                json!({
                    "id": context.id,
                    "kind": context.kind.as_str(),
                    "label": context.label,
                    "capabilities": parse_json_or_string(&context.capabilities_json),
                    "lastProbeAt": context.last_probe_at,
                    "lastProbeStatus": context.last_probe_status,
                    "lastProbeError": context.last_probe_error
                })
            })
            .collect::<Vec<_>>();
        pretty_json(&json!({ "contexts": contexts }))
    }

    async fn run_in_context(&self, args: &Value) -> ToolResult {
        let tool = run_context::RunInContextTool::new(
            self.store.clone(),
            self.run_manager.clone(),
            self.cfg.project_id.clone(),
            self.cfg.frame_id.clone(),
        );
        let env = BridgeToolEnv {
            project_root: self.cfg.project_root.clone(),
        };
        tool.run(args, &env).await
    }

    async fn get_run(&self, args: &Value) -> ToolResult {
        let tool = run_context::GetRunTool::new(self.store.clone(), self.cfg.project_id.clone());
        let env = BridgeToolEnv {
            project_root: self.cfg.project_root.clone(),
        };
        tool.run(args, &env).await
    }

    async fn monitor_run(&self, args: &Value) -> ToolResult {
        let tool =
            run_context::MonitorRunTool::new(self.store.clone(), self.cfg.project_id.clone());
        let env = BridgeToolEnv {
            project_root: self.cfg.project_root.clone(),
        };
        tool.run(args, &env).await
    }

    async fn cancel_run(&self, args: &Value) -> ToolResult {
        let tool = run_context::CancelRunTool::new(
            self.store.clone(),
            self.run_manager.clone(),
            self.cfg.project_id.clone(),
        );
        let env = BridgeToolEnv {
            project_root: self.cfg.project_root.clone(),
        };
        tool.run(args, &env).await
    }

    /// Park the agent's question in the store and block until the host
    /// answers or expires it. This process shares nothing with the host but
    /// SQLite, so the pending row IS the handshake: the host's turn loop
    /// surfaces it to the UI, `respond_ask_user` writes the answer, and the
    /// poll below consumes it. Deliberately no short timeout — the user may
    /// answer much later, matching the ACP permission policy.
    async fn ask_user(&self, frame_id: &str, args: &Value) -> Result<String> {
        let body = acp_question_body(args).map_err(anyhow::Error::msg)?;
        let request_id = uuid::Uuid::new_v4().to_string();
        self.store
            .insert_ask_user_request(&request_id, frame_id, &body.to_string())
            .await?;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            match self.store.poll_ask_user_answer(&request_id).await? {
                wisp_store::AskUserPoll::Pending => {}
                wisp_store::AskUserPoll::Answered(answer) => return Ok(answer),
                wisp_store::AskUserPoll::Gone => {
                    return Err(anyhow!("the question expired before it was answered"))
                }
            }
        }
    }
}

async fn filter_skills(
    store: &Store,
    project_id: &str,
    raw: SkillIndex,
    always_enabled: &HashSet<String>,
) -> SkillIndex {
    let tags = load_skill_tags(store).await;
    let raw = raw.with_tag_overrides(&tags);
    let mut enabled = if let Some(enabled) = load_enabled_skill_names(store, project_id).await {
        enabled
    } else {
        let disabled = load_disabled_skills(store).await;
        raw.all()
            .iter()
            .filter(|skill| !disabled.contains(&skill.name))
            .map(|skill| skill.name.clone())
            .collect()
    };
    enabled.extend(always_enabled.iter().cloned());
    raw.filtered_by_names(Some(&enabled))
}

fn pretty_json(value: &Value) -> Result<String> {
    serde_json::to_string_pretty(value).context("serialize Wisp bridge response")
}

fn bounded_i64(args: &Value, name: &str, default: i64, min: i64, max: i64) -> i64 {
    args.get(name)
        .and_then(Value::as_i64)
        .unwrap_or(default)
        .clamp(min, max)
}

fn parse_json_or_string(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
}

fn tool_call_result(text: impl Into<String>, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text.into() }],
        "isError": is_error
    })
}

fn search_tool_catalog(tools: Vec<Value>, args: &Value) -> Result<String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .ok_or_else(|| anyhow!("missing required argument 'query'"))?
        .to_lowercase();
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|limit| limit as usize)
        .unwrap_or(DEFAULT_TOOL_SEARCH_LIMIT)
        .clamp(1, MAX_TOOL_SEARCH_LIMIT);
    let browse = query == "*";
    let terms: Vec<_> = query.split_whitespace().collect();
    let total_hidden_tools = tools.len();
    let mut matches = vec![];
    for mut tool in tools {
        let name = tool["name"].as_str().unwrap_or_default().to_lowercase();
        let description = tool["description"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase();
        let parameters = tool["inputSchema"].to_string().to_lowercase();
        let mut score = usize::from(browse);
        if name == query {
            score += 1_000;
        } else if name.contains(&query) {
            score += 100;
        }
        if description.contains(&query) {
            score += 50;
        }
        for term in &terms {
            if name.contains(term) {
                score += 20;
            }
            if description.contains(term) {
                score += 5;
            }
            if parameters.contains(term) {
                score += 1;
            }
        }
        if score > 0 {
            tool["description"] = Value::String(truncate_catalog_description(
                tool["description"].as_str().unwrap_or_default(),
            ));
            matches.push((score, name, tool));
        }
    }
    matches.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    let matched_tools = matches.len();
    let results: Vec<_> = matches
        .into_iter()
        .take(limit)
        .map(|(_, _, tool)| {
            json!({
                "tool_name": tool["name"],
                "description": tool["description"],
                "input_schema": tool["inputSchema"],
            })
        })
        .collect();
    Ok(serde_json::to_string_pretty(&json!({
        "results": results,
        "matched_tools": matched_tools,
        "total_hidden_tools": total_hidden_tools,
        "next": "Call 'wisp_use_tool' with a returned tool_name and matching tool_input. Use query '*' to browse.",
    }))?)
}

fn truncate_catalog_description(value: &str) -> String {
    if value.chars().count() <= MAX_TOOL_DESCRIPTION_CHARS {
        return value.to_string();
    }
    let mut truncated: String = value.chars().take(MAX_TOOL_DESCRIPTION_CHARS).collect();
    truncated.push_str("… [truncated]");
    truncated
}

fn search_tools_tool_schema() -> Value {
    json!({
        "name": "wisp_search_tools",
        "description": "Search enabled Wisp scientific and custom MCP tools. Returns only matching input schemas instead of exposing the full catalog on every request.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Capability, connector, action, known tool name, or '*' to browse" },
                "limit": { "type": "integer", "description": "Maximum matches to return (default 5, maximum 10)" }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

fn use_tool_tool_schema() -> Value {
    json!({
        "name": "wisp_use_tool",
        "description": "Call a Wisp MCP tool found by wisp_search_tools. tool_input must match the returned input_schema.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": { "type": "string", "description": "Exact tool_name returned by wisp_search_tools" },
                "tool_input": { "type": "object", "description": "Arguments matching the selected tool's input_schema", "additionalProperties": true }
            },
            "required": ["tool_name", "tool_input"],
            "additionalProperties": false
        }
    })
}

fn get_capabilities_tool_schema() -> Value {
    json!({
        "name": "wisp_get_capabilities",
        "description": "Describe the project-scoped Wisp Harness capabilities granted to this ACP session, including intentionally unavailable write operations.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

/// The card body for a bridge question: the built-in tool's validated shape,
/// re-sourced to `acp`, minus the built-in note. That note tells the agent to
/// end its turn and wait for the next user message; here the answer returns
/// inside this very tool call, so it would only mislead.
fn acp_question_body(args: &Value) -> Result<Value, String> {
    let mut body = wisp_tools::ask_user::question_body(args)?;
    body["source"] = json!("acp");
    body.as_object_mut()
        .expect("question_body returns an object")
        .remove("note");
    Ok(body)
}

fn ask_user_tool_schema() -> Value {
    json!({
        "name": "ask_user",
        "description": "Ask the Wisp user a question and wait for their decision. Use it when you hit \
             a real fork only they can settle — a destructive step, a choice between approaches, \
             missing requirements — not for confirmations you can infer. Offer the plausible choices \
             as options and leave freeform on unless the answer must be one of them. This call blocks \
             until the user answers; the answer is returned as the tool result.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "question": { "type": "string", "description": "The question, complete and self-contained." },
                "options": {
                    "type": "array",
                    "description": "Suggested answers the user can pick with one click.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string", "description": "Short answer text; picking it sends exactly this." },
                            "description": { "type": "string", "description": "Optional one-line consequence or context." }
                        },
                        "required": ["label"]
                    }
                },
                "allow_freeform": { "type": "boolean", "description": "Let the user type their own answer. Defaults to true." }
            },
            "required": ["question"],
            "additionalProperties": false
        }
    })
}

fn search_memory_tool_schema() -> Value {
    json!({
        "name": "wisp_search_memory",
        "description": "Search the active project's durable Wisp memory with 1-4 complementary retrieval queries. Preserve exact identifiers in an exact query and add concept, procedural, or temporal queries only when useful. Read-only; does not append or alter memory.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "queries": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 4,
                    "description": "Complementary, self-contained retrieval queries.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "minLength": 1 },
                            "kind": { "type": "string", "enum": ["exact", "concept", "procedural", "temporal"] }
                        },
                        "required": ["text", "kind"],
                        "additionalProperties": false
                    }
                },
                "time_hint": { "type": "string", "enum": ["recent"] },
                "max_results": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
            },
            "required": ["queries"],
            "additionalProperties": false
        }
    })
}

fn list_artifacts_tool_schema() -> Value {
    json!({
        "name": "wisp_list_artifacts",
        "description": "List persisted artifacts owned by the active Wisp project, optionally filtering by filename.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Optional filename substring" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 }
            },
            "additionalProperties": false
        }
    })
}

fn get_research_graph_tool_schema() -> Value {
    json!({
        "name": "wisp_get_research_graph",
        "description": "Read the active project's Wisp research graph (nodes and edges).",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

fn list_execution_contexts_tool_schema() -> Value {
    json!({
        "name": "wisp_list_execution_contexts",
        "description": "List Wisp execution contexts and probe/capability summaries without exposing stored connection configuration.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

fn run_in_context_tool_schema() -> Value {
    json!({
        "name": "wisp_run_in_context",
        "description": "Submit a persisted background Wisp Run in an execution context (`local`, `ssh:<alias>`, or `wsl:<distro>`). For Python/R work, declare a safe preflight for interpreter, package, file, and syntax checks; it never installs packages or executes the requested command as a dry run. Set wait_for_completion=true for direct model-free waiting, or call wisp_monitor_run with the returned id. If wisp_monitor_run returns wait_interrupted, the Run is still running: respond, then call it again with the same id. Do not resubmit. Never poll with wisp_get_run. If the result has already_run, nothing was submitted because another conversation of the project ran this command: follow its next_action. Dangerous commands require approval and are rejected in this non-interactive bridge.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "context_id": { "type": "string", "description": "Execution context id, e.g. local, ssh:gpu, wsl:Ubuntu" },
                "command": { "type": "string", "description": "Command to execute in that context" },
                "title": { "type": "string", "description": "Short run title" },
                "timeout_secs": { "type": "integer", "description": "Job wall timeout in seconds: 1s..7d (default 4h) for local, WSL, and SSH" },
                "wait_for_completion": { "type": "boolean", "description": "Suspend the tool until the Run is terminal or mid-turn user guidance arrives, without repeatedly calling wisp_get_run (default false). If wait_interrupted, respond then call wisp_monitor_run to resume waiting." },
                "rerun": { "type": "boolean", "description": "Submit even though another conversation of this project already ran the same command (default false). Set it only after the user chose to run it again" },
                "preflight": {
                    "type": "object",
                    "description": "Safe declarative Python/R checks performed before Run submission",
                    "properties": {
                        "language": { "type": "string", "enum": ["python", "r"] },
                        "packages": {
                            "type": "array",
                            "description": "Explicit Python import module names or R package names; nothing is installed",
                            "items": { "type": "string" },
                            "maxItems": 32
                        },
                        "paths": {
                            "type": "array",
                            "description": "Project-relative files that must exist",
                            "items": { "type": "string" },
                            "maxItems": 32
                        },
                        "syntax_paths": {
                            "type": "array",
                            "description": "Project-relative .py/.R files to parse without executing",
                            "items": { "type": "string" },
                            "maxItems": 32
                        },
                        "allow_warnings": {
                            "type": "boolean",
                            "description": "Proceed after non-fatal warnings only after explicit user approval"
                        }
                    },
                    "required": ["language"],
                    "additionalProperties": false
                },
                "input_paths": {
                    "type": "array",
                    "description": "Optional project-relative files staged flat into an SSH Run workdir",
                    "items": { "type": "string" }
                },
                "output_specs": {
                    "type": "array",
                    "description": "Optional output specs selecting which results are registered (and, for SSH Runs, downloaded back with checksum verification). Explicit ssh:// URIs register remote references without download",
                    "items": {
                        "type": "object",
                        "properties": {
                            "glob": { "type": "string" },
                            "kind": { "type": "string" },
                            "residency": { "type": "string", "enum": ["local", "remote", "auto"] },
                            "max_file_mb": { "type": "integer" },
                            "max_total_mb": { "type": "integer" }
                        },
                        "required": ["glob", "kind", "residency"]
                    }
                }
            },
            "required": ["context_id", "command"]
        }
    })
}

fn get_run_tool_schema() -> Value {
    json!({
        "name": "wisp_get_run",
        "description": "Read one immediate Run status snapshot. Do not call repeatedly to wait; call wisp_monitor_run for live monitoring until completion or mid-turn guidance.",
        "inputSchema": {
            "type": "object",
            "properties": { "run_id": { "type": "string" } },
            "required": ["run_id"],
            "additionalProperties": false
        }
    })
}

fn monitor_run_tool_schema() -> Value {
    json!({
        "name": "wisp_monitor_run",
        "description": "Monitor one existing long-running Run until it finishes or mid-turn user guidance arrives. Call this instead of repeatedly calling wisp_get_run; Wisp waits without repeated model calls or token use. If wait_interrupted is true, the Run is still running: respond, then call wisp_monitor_run again with the same id. Do not resubmit.",
        "inputSchema": {
            "type": "object",
            "properties": { "run_id": { "type": "string" } },
            "required": ["run_id"],
            "additionalProperties": false
        }
    })
}

fn cancel_run_tool_schema() -> Value {
    json!({
        "name": "wisp_cancel_run",
        "description": "Request cancellation of a submitted or running Run. SSH Runs remain `cancelling` until the remote process group confirms termination.",
        "inputSchema": {
            "type": "object",
            "properties": { "run_id": { "type": "string" } },
            "required": ["run_id"],
            "additionalProperties": false
        }
    })
}

async fn delegate_tasks_tool_schema(
    store: &Store,
    project: &ActiveProject,
    frame_id: &str,
    app_data: &Path,
) -> Result<Value> {
    let schema = crate::delegation_tool::delegate_tasks_schema(store, project, frame_id, app_data)
        .await
        .map_err(anyhow::Error::msg)?;
    Ok(json!({
        "name": "wisp_delegate_tasks",
        "description": schema.function.description,
        "inputSchema": schema.function.parameters,
    }))
}

fn get_delegated_result_tool_schema() -> Value {
    let schema = crate::delegation_tool::get_delegated_result_schema();
    json!({
        "name": "wisp_get_delegated_result",
        "description": schema.function.description,
        "inputSchema": schema.function.parameters,
    })
}

fn is_builtin_tool(name: &str) -> bool {
    matches!(
        name,
        "wisp_get_capabilities"
            | "ask_user"
            | "wisp_list_skills"
            | "wisp_use_skill"
            | "wisp_search_tools"
            | "wisp_use_tool"
            | "wisp_search_memory"
            | "wisp_list_artifacts"
            | "wisp_get_research_graph"
            | "wisp_list_execution_contexts"
            | "wisp_run_in_context"
            | "wisp_get_run"
            | "wisp_monitor_run"
            | "wisp_cancel_run"
            | "wisp_delegate_tasks"
            | "wisp_get_delegated_result"
    )
}

struct BridgeToolEnv {
    project_root: PathBuf,
}

#[async_trait::async_trait]
impl ToolEnv for BridgeToolEnv {
    fn project_root(&self) -> &Path {
        &self.project_root
    }
    async fn confirm(&self, _message: &str) -> bool {
        false
    }
    async fn approval_mode(&self, _tool: &str) -> Approval {
        Approval::Allow
    }
    fn danger_auto_approve(&self) -> bool {
        false
    }
    async fn emit(&self, _event: ToolEvent) {}
}

pub(crate) fn sanitize_tool_part(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".into()
    } else {
        out
    }
}

/// Local requests never acquire the discovery lock. Only requests that expose
/// or call remote tools share initialization; publish a complete snapshot so
/// cancelling discovery cannot leave its loaded flags set on a partial catalog.
struct BridgeDispatcher {
    local: BridgeServer,
    remote: tokio::sync::Mutex<Option<BridgeServer>>,
}

impl BridgeDispatcher {
    fn new(local: BridgeServer) -> Self {
        Self {
            local,
            remote: tokio::sync::Mutex::new(None),
        }
    }

    async fn handle(&self, req: JsonRpcIn) -> Option<Value> {
        let needs_remote = match req.method.as_str() {
            "tools/list" => !self.local.allowed_connectors().is_empty(),
            "tools/call" => req
                .params
                .as_ref()
                .and_then(|params| params.get("name"))
                .and_then(Value::as_str)
                .is_some_and(|name| {
                    matches!(name, "wisp_search_tools" | "wisp_use_tool") || !is_builtin_tool(name)
                }),
            _ => false,
        };
        let mut snapshot = if needs_remote {
            let mut remote = self.remote.lock().await;
            if remote.is_none() {
                let mut candidate = self.local.clone();
                if let Err(error) = candidate.ensure_remote_tools().await {
                    return req.id.map(|id| {
                        json!({"jsonrpc":"2.0", "id":id,
                        "error":{"code":-32000,"message":error.to_string()}})
                    });
                }
                *remote = Some(candidate);
            }
            remote.as_ref().unwrap().clone()
        } else {
            self.local.clone()
        };
        snapshot.handle(req).await
    }
}

pub(crate) async fn run_stdio(cfg: BridgeConfig) -> Result<()> {
    let server = Arc::new(BridgeDispatcher::new(BridgeServer::new(cfg).await?));
    // A streaming lease lets the Host cancel this bridge's calls on process loss.
    let lease = if let Some(config) = crate::mcp_broker::proxy_config() {
        let (base, token) = (&config.base, &config.token);
        let url = reqwest::Url::parse(&base)?;
        if url.host_str() != Some("127.0.0.1") || url.scheme() != "http" {
            anyhow::bail!("Invalid private MCP broker address");
        }
        let mut response = reqwest::Client::builder()
            .no_proxy()
            .build()?
            .get(format!("{base}/lease"))
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?;
        Some(tokio::spawn(async move {
            while matches!(response.chunk().await, Ok(Some(_))) {}
        }))
    } else {
        None
    };
    let mut reader = BufReader::new(tokio::io::stdin());
    let (responses, mut output) = tokio::sync::mpsc::channel::<Value>(64);
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(response) = output.recv().await {
            stdout.write_all(format!("{response}\n").as_bytes()).await?;
            stdout.flush().await?;
        }
        Ok::<_, std::io::Error>(())
    });
    let mut tasks = tokio::task::JoinSet::new();
    let pending = Arc::new(std::sync::Mutex::new(HashMap::<
        String,
        tokio::task::AbortHandle,
    >::new()));
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        let Ok(req) = serde_json::from_str::<JsonRpcIn>(line.trim()) else {
            continue;
        };
        if req.method == "notifications/cancelled" {
            let id = req
                .params
                .as_ref()
                .and_then(|p| p.get("requestId"))
                .map(Value::to_string)
                .unwrap_or_default();
            if let Some(task) = pending.lock().unwrap().remove(&id) {
                task.abort();
            }
            continue;
        }
        let Some(id) = req.id.as_ref().map(Value::to_string) else {
            continue;
        };
        if pending.lock().unwrap().contains_key(&id) || pending.lock().unwrap().len() >= 64 {
            continue;
        }
        let server = server.clone();
        let responses = responses.clone();
        let pending_task = pending.clone();
        let request_id = id.clone();
        // Start only after the abort handle is registered (avoids completed-task leaks).
        let (start, ready) = tokio::sync::oneshot::channel();
        let task = tasks.spawn(async move {
            let _ = ready.await;
            if let Some(response) = server.handle(req).await {
                let _ = responses.send(response).await;
            }
            pending_task.lock().unwrap().remove(&request_id);
        });
        pending.lock().unwrap().insert(id, task);
        let _ = start.send(());
        while tasks.try_join_next().is_some() {}
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    // Drop the lease only after dropping all call futures; the Host never kills plugins here.
    if let Some(lease) = lease {
        lease.abort();
        let _ = lease.await;
    }
    drop(responses);
    writer.await??;
    Ok(())
}

/// CLI args for the `--wisp-mcp-bridge` re-exec mode used by ACP agents.
fn parse_mcp_bridge_cli_args() -> BridgeConfig {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut app_data: Option<PathBuf> = None;
    let mut project_root: Option<PathBuf> = None;
    let mut resource_root: Option<PathBuf> = None;
    let mut project_id = "default".to_string();
    let mut frame_id: Option<String> = None;
    let mut allowed_tools = HashSet::new();
    let mut tool_filter_present = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--app-data" => {
                i += 1;
                app_data = args.get(i).map(PathBuf::from);
            }
            "--project-root" => {
                i += 1;
                project_root = args.get(i).map(PathBuf::from);
            }
            "--resource-root" => {
                i += 1;
                resource_root = args.get(i).map(PathBuf::from);
            }
            "--project-id" => {
                i += 1;
                if let Some(v) = args.get(i).filter(|s| !s.trim().is_empty()) {
                    project_id = v.clone();
                }
            }
            "--frame-id" => {
                i += 1;
                frame_id = args.get(i).filter(|s| !s.trim().is_empty()).cloned();
            }
            "--allow-tool" => {
                tool_filter_present = true;
                i += 1;
                if let Some(value) = args.get(i).filter(|value| !value.trim().is_empty()) {
                    allowed_tools.insert(value.clone());
                }
            }
            _ => {}
        }
        i += 1;
    }
    let app_data = app_data.unwrap_or_else(|| {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from(".wisp"))
            .join("wisp-science")
    });
    let project_root = project_root.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let resource_root = resource_root.or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
    });
    BridgeConfig {
        app_data,
        project_root,
        resource_root,
        project_id,
        frame_id,
        allowed_tools: tool_filter_present.then_some(allowed_tools),
    }
}

pub fn run_mcp_bridge_cli() {
    crate::mcp_broker::capture_proxy_environment();
    let cfg = parse_mcp_bridge_cli_args();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("create Wisp MCP bridge runtime");
    if let Err(e) = rt.block_on(run_stdio(cfg)) {
        eprintln!("Wisp MCP bridge error: {e:?}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_requests_bypass_blocked_discovery_and_do_not_initialize_plugins() {
        let base =
            std::env::temp_dir().join(format!("wisp-bridge-dispatch-{}", uuid::Uuid::new_v4()));
        let server = BridgeServer::new(BridgeConfig {
            app_data: base.join("app-data"),
            project_root: base.join("project"),
            resource_root: None,
            project_id: "p".into(),
            frame_id: None,
            allowed_tools: None,
        })
        .await
        .unwrap();
        let dispatcher = BridgeDispatcher::new(server);
        // Hold the same lock a slow remote initialization owns. Poll a real
        // discovery request into it before issuing local/control requests.
        let discovery = dispatcher.remote.lock().await;
        let mut remote = Box::pin(dispatcher.handle(JsonRpcIn {
            id: Some(json!(1)),
            method: "tools/call".into(),
            params: Some(json!({"name":"wisp_search_tools","arguments":{"query":"echo"}})),
        }));
        assert!(futures_util::poll!(remote.as_mut()).is_pending());
        for (id, method, params) in [
            (2, "initialize", None),
            (3, "tools/list", None),
            (
                4,
                "tools/call",
                Some(json!({"name":"wisp_list_skills","arguments":{}})),
            ),
            (
                5,
                "tools/call",
                Some(json!({"name":"wisp_get_run","arguments":{"run_id":"missing"}})),
            ),
            (
                6,
                "tools/call",
                Some(json!({"name":"wisp_cancel_run","arguments":{"run_id":"missing"}})),
            ),
            (
                7,
                "tools/call",
                Some(json!({"name":"ask_user","arguments":{"question":"test"}})),
            ),
        ] {
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                dispatcher.handle(JsonRpcIn {
                    id: Some(json!(id)),
                    method: method.into(),
                    params,
                }),
            )
            .await
            .expect("local request waited on plugin discovery")
            .unwrap();
            assert_eq!(response["id"], id);
            assert!(response.get("result").is_some() || response.get("error").is_some());
        }
        assert!(
            discovery.is_none(),
            "local calls must not initialize remote tools"
        );
        drop(remote);
        drop(discovery);
        drop(dispatcher);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn remote_dispatch_keeps_grants_and_shares_the_discovered_catalog() {
        let base =
            std::env::temp_dir().join(format!("wisp-bridge-catalog-{}", uuid::Uuid::new_v4()));
        let mut server = BridgeServer::new(BridgeConfig {
            app_data: base.join("app-data"),
            project_root: base.join("project"),
            resource_root: None,
            project_id: "p".into(),
            frame_id: None,
            allowed_tools: Some(HashSet::from([
                crate::delegation_resources::connector_token("pubmed"),
            ])),
        })
        .await
        .unwrap();
        // Preloaded local native tools exercise real listing/dispatch without
        // a provider, Python environment, or external network.
        server.bundled_bio_tools_loaded = true;
        server.custom_mcp_tools_loaded = true;
        server.register_native_bio_tools("mcp_bio", &mut HashSet::new());
        let dispatcher = BridgeDispatcher::new(server);
        let listed = dispatcher
            .handle(JsonRpcIn {
                id: Some(json!(1)),
                method: "tools/list".into(),
                params: None,
            })
            .await
            .unwrap();
        assert!(listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "search_articles"));
        assert!(dispatcher.remote.lock().await.is_some());
        let called = dispatcher
            .handle(JsonRpcIn {
                id: Some(json!(2)),
                method: "tools/call".into(),
                params: Some(json!({"name":"search_articles","arguments":{"query":""}})),
            })
            .await
            .unwrap();
        assert_eq!(called["result"]["isError"], true);
        assert!(called.to_string().contains("query must contain"));
        let denied = dispatcher
            .handle(JsonRpcIn {
                id: Some(json!(3)),
                method: "tools/call".into(),
                params: Some(json!({"name":"wisp_get_run","arguments":{"run_id":"missing"}})),
            })
            .await
            .unwrap();
        assert!(denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outside this Agent's capability grant"));
        drop(dispatcher);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn native_bio_registration_honors_filters_grants_and_errors_without_python() {
        let base = std::env::temp_dir().join(format!("wisp_native_bio_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut server = BridgeServer::new(BridgeConfig {
            app_data: base.join("app-data"),
            project_root,
            resource_root: None,
            project_id: "project-a".into(),
            frame_id: None,
            allowed_tools: Some(HashSet::from([
                crate::delegation_resources::connector_token("pubmed"),
            ])),
        })
        .await
        .unwrap();
        server.bundled_bio_tools_loaded = true;
        server.custom_mcp_tools_loaded = true;
        let mut skip = HashSet::new();
        server.register_native_bio_tools("mcp_not_a_domain", &mut skip);
        assert!(server.routes.is_empty());
        let mut disabled = wisp_bio::catalog()
            .into_iter()
            .map(|(_, schema)| schema.function.name)
            .collect();
        server.register_native_bio_tools("mcp_bio", &mut disabled);
        assert!(server.routes.is_empty());
        server.register_native_bio_tools("mcp_bio", &mut skip);
        let native: std::collections::BTreeSet<_> = wisp_bio::catalog()
            .into_iter()
            .map(|(_, schema)| schema.function.name)
            .collect();
        assert!(native.contains("search_articles"));
        assert!(native.contains("convert_article_ids"));
        assert_eq!(server.routes.len(), native.len());
        assert_eq!(skip.len(), native.len());
        for name in &native {
            assert!(matches!(server.routes[name], Route::NativeBio { .. }));
            assert!(skip.contains(name));
        }
        assert!(server.tool_authorized("search_articles"));
        assert!(server.tool_authorized("convert_article_ids"));
        assert!(!wisp_runtime::PythonEnv::managed(&server.cfg.app_data)
            .python()
            .exists());
        let error = server
            .tools_call(json!({
                "name": "search_articles", "arguments": {"query": ""}
            }))
            .await
            .unwrap();
        assert_eq!(error["isError"], true);
        assert!(error.to_string().contains("query must contain"));
        server.cfg.allowed_tools = Some(HashSet::new());
        assert!(!server.tool_authorized("search_articles"));
        assert!(server
            .tools_call(json!({
                "name": "search_articles", "arguments": {"query": ""}
            }))
            .await
            .is_err());
        drop(server);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn sanitizes_custom_tool_parts() {
        assert_eq!(sanitize_tool_part("abc.Def/g"), "abc_Def_g");
        assert_eq!(sanitize_tool_part(""), "tool");
    }

    #[test]
    fn acp_question_body_is_the_card_shape_without_the_built_in_note() {
        let body = acp_question_body(&json!({
            "question": "Overwrite the results directory?",
            "options": [{ "label": "Overwrite", "description": "the previous run is lost" }],
            "allow_freeform": false,
        }))
        .unwrap();

        assert_eq!(body["source"], "acp");
        assert_eq!(body["question"], "Overwrite the results directory?");
        assert_eq!(body["options"][0]["label"], "Overwrite");
        assert_eq!(body["allow_freeform"], false);
        // The built-in note ends the agent's turn; the bridge answers inside
        // the call, so carrying it over would tell the agent to stop waiting.
        assert!(body.get("note").is_none(), "{body}");
        assert!(acp_question_body(&json!({ "question": "  " })).is_err());
    }

    #[test]
    fn ask_user_bridge_schema_matches_the_built_in_tool() {
        let schema = ask_user_tool_schema();
        assert_eq!(schema["name"], wisp_tools::ask_user::ASK_USER);
        let properties = &schema["inputSchema"]["properties"];
        assert_eq!(properties["question"]["type"], "string");
        assert_eq!(properties["options"]["items"]["required"][0], "label");
        assert_eq!(properties["allow_freeform"]["type"], "boolean");
        assert!(schema["description"]
            .as_str()
            .unwrap()
            .contains("blocks until the user answers"));
    }

    #[test]
    fn run_control_plane_schemas_match_current_contract() {
        assert_eq!(
            get_capabilities_tool_schema()["name"],
            "wisp_get_capabilities"
        );
        assert_eq!(search_memory_tool_schema()["name"], "wisp_search_memory");
        assert_eq!(search_tools_tool_schema()["name"], "wisp_search_tools");
        assert_eq!(use_tool_tool_schema()["name"], "wisp_use_tool");
        assert_eq!(list_artifacts_tool_schema()["name"], "wisp_list_artifacts");
        assert_eq!(
            get_research_graph_tool_schema()["name"],
            "wisp_get_research_graph"
        );
        assert_eq!(
            list_execution_contexts_tool_schema()["name"],
            "wisp_list_execution_contexts"
        );
        let run = run_in_context_tool_schema();
        assert_eq!(run["name"], "wisp_run_in_context");
        assert!(run["description"]
            .as_str()
            .unwrap()
            .contains("wait_for_completion"));
        let properties = &run["inputSchema"]["properties"];
        assert!(properties["timeout_secs"]["description"]
            .as_str()
            .unwrap()
            .contains("7d"));
        assert_eq!(properties["input_paths"]["items"]["type"], "string");
        assert_eq!(properties["wait_for_completion"]["type"], "boolean");
        assert_eq!(properties["rerun"]["type"], "boolean");
        assert!(properties["output_specs"]["description"]
            .as_str()
            .unwrap()
            .contains("ssh://"));

        assert_eq!(get_run_tool_schema()["name"], "wisp_get_run");
        assert_eq!(monitor_run_tool_schema()["name"], "wisp_monitor_run");
        assert_eq!(cancel_run_tool_schema()["name"], "wisp_cancel_run");
        let delegated_result = get_delegated_result_tool_schema();
        assert_eq!(delegated_result["name"], "wisp_get_delegated_result");
        assert_eq!(
            delegated_result["inputSchema"]["required"],
            json!(["workflow_id", "task_id"])
        );
    }

    #[test]
    fn run_control_plane_names_are_reserved() {
        for name in [
            "wisp_get_capabilities",
            "wisp_list_skills",
            "wisp_use_skill",
            "wisp_search_tools",
            "wisp_use_tool",
            "wisp_search_memory",
            "wisp_list_artifacts",
            "wisp_get_research_graph",
            "wisp_list_execution_contexts",
            "wisp_run_in_context",
            "wisp_get_run",
            "wisp_monitor_run",
            "wisp_cancel_run",
            "wisp_delegate_tasks",
            "wisp_get_delegated_result",
        ] {
            assert!(is_builtin_tool(name), "{name} must be reserved");
        }
        assert!(!is_builtin_tool("third_party_run"));
    }

    #[test]
    fn bridge_mcp_catalog_is_searched_on_demand() {
        let catalog = vec![
            json!({
                "name": "pubmed_search",
                "description": "Search biomedical literature.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } }
                }
            }),
            json!({
                "name": "notion_create_page",
                "description": "Create a Notion page.",
                "inputSchema": { "type": "object", "properties": {} }
            }),
        ];

        let result = search_tool_catalog(catalog, &json!({ "query": "biomedical" })).unwrap();
        let result: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["total_hidden_tools"], 2);
        assert_eq!(result["results"].as_array().unwrap().len(), 1);
        assert_eq!(result["results"][0]["tool_name"], "pubmed_search");
        assert_eq!(
            result["results"][0]["input_schema"]["properties"]["query"]["type"],
            "string"
        );
    }

    #[tokio::test]
    async fn custom_bridge_preserves_rich_results_for_direct_and_dispatch_calls() {
        let expected = json!({
            "content": [
                {"type": "text", "text": "NEXT_ACTION: ask_user"},
                {"type": "image", "mimeType": "image/png", "data": "aW1hZ2U="}
            ],
            "structuredContent": {"planDigest": "exact"},
            "_meta": {"appOnly": "not-model-context"},
            "isError": true
        });
        let response = expected.clone();
        let router = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(request): axum::Json<Value>| {
                let response = response.clone();
                async move {
                    let result = if request["method"] == "tools/call" {
                        response
                    } else {
                        json!({"protocolVersion": "2024-11-05", "capabilities": {},
                               "serverInfo": {"name": "fixture", "version": "1"}})
                    };
                    axum::Json(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = Arc::new(
            wisp_mcp::McpClient::connect_http_with_proxy(&url, &[], "none")
                .await
                .unwrap(),
        );
        let base = std::env::temp_dir().join(format!("wisp_bridge_rich_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut server = BridgeServer::new(BridgeConfig {
            app_data: base.join("app-data"),
            project_root,
            resource_root: None,
            project_id: "rich-test".into(),
            frame_id: None,
            allowed_tools: None,
        })
        .await
        .unwrap();
        server.bundled_bio_tools_loaded = true;
        server.custom_mcp_tools_loaded = true;
        server.routes.insert(
            "fixture_preview".into(),
            Route::Custom {
                connector_id: "fixture".into(),
                client,
                remote_name: "preview".into(),
                description: String::new(),
                input_schema: json!({"type": "object"}),
            },
        );
        for params in [
            json!({"name": "fixture_preview", "arguments": {}}),
            json!({"name": "wisp_use_tool", "arguments": {"tool_name": "fixture_preview", "tool_input": {}}}),
        ] {
            assert_eq!(server.tools_call(params).await.unwrap(), expected);
        }
        drop(server);
        service.abort();
        let _ = service.await;
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn delegated_bridge_lists_and_calls_only_granted_tools() {
        let base = std::env::temp_dir().join(format!("wisp_mcp_filtered_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut server = BridgeServer::new(BridgeConfig {
            app_data: base.join("app-data"),
            project_root,
            resource_root: None,
            project_id: "project-a".into(),
            frame_id: None,
            allowed_tools: Some(HashSet::from([
                "wisp_list_execution_contexts".into(),
                "wisp_get_run".into(),
            ])),
        })
        .await
        .unwrap();
        server
            .store
            .upsert_execution_context(
                &wisp_store::ExecutionContext::new("ssh:not-selected", "Private host").unwrap(),
            )
            .await
            .unwrap();

        let listed = server.tools_list().await.unwrap();
        let names = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<HashSet<_>>();
        assert_eq!(
            names,
            HashSet::from(["wisp_list_execution_contexts", "wisp_get_run"])
        );
        let contexts = server.execution_contexts_text().await.unwrap();
        assert!(contexts.contains("local"));
        assert!(!contexts.contains("ssh:not-selected"));
        assert!(server
            .tools_call(json!({"name":"wisp_search_memory","arguments":{}}))
            .await
            .unwrap_err()
            .to_string()
            .contains("outside this Agent's capability grant"));

        drop(server);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn delegated_bridge_exposes_only_explicitly_granted_skills() {
        let base =
            std::env::temp_dir().join(format!("wisp_mcp_skill_filter_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        for (name, body) in [
            ("papers", "paper guidance"),
            ("private", "private guidance"),
        ] {
            let dir = project_root.join(".wisp/skills").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: test\n---\n{body}"),
            )
            .unwrap();
        }
        let mut server = BridgeServer::new(BridgeConfig {
            app_data: base.join("app-data"),
            project_root,
            resource_root: None,
            project_id: "project-a".into(),
            frame_id: None,
            allowed_tools: Some(HashSet::from([crate::delegation_resources::skill_token(
                "papers",
            )])),
        })
        .await
        .unwrap();

        let listed = server.tools_list().await.unwrap();
        let names = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<HashSet<_>>();
        assert_eq!(names, HashSet::from(["wisp_list_skills", "wisp_use_skill"]));
        let skills = server
            .tools_call(json!({"name":"wisp_list_skills","arguments":{}}))
            .await
            .unwrap()
            .to_string();
        assert!(skills.contains("papers"));
        assert!(!skills.contains("private"));
        let denied = server
            .tools_call(json!({
                "name":"wisp_use_skill",
                "arguments":{"name":"private"}
            }))
            .await
            .unwrap();
        assert_eq!(denied["isError"], true);

        drop(server);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn dynamic_delegation_tools_are_listed_for_conversation_bound_bridges() {
        let base =
            std::env::temp_dir().join(format!("wisp_mcp_delegation_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        let app_data = base.join("app-data");
        std::fs::create_dir_all(&project_root).unwrap();
        let cfg = BridgeConfig {
            app_data,
            project_root: project_root.clone(),
            resource_root: None,
            project_id: "project-a".into(),
            frame_id: Some("frame-a".into()),
            allowed_tools: None,
        };
        let mut server = BridgeServer::new(cfg).await.unwrap();
        server.bundled_bio_tools_loaded = true;
        server.custom_mcp_tools_loaded = true;
        server
            .store
            .create_project("project-a", "A", &project_root.to_string_lossy())
            .await
            .unwrap();
        server
            .store
            .create_frame("frame-a", "project-a", "Agent", "model")
            .await
            .unwrap();

        let enabled = server.tools_list().await.unwrap();
        assert!(enabled.to_string().contains("wisp_delegate_tasks"));
        assert!(enabled.to_string().contains("wisp_get_delegated_result"));
        let inline_schema = enabled["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "wisp_delegate_tasks")
            .unwrap();
        assert_eq!(
            inline_schema["inputSchema"]["required"],
            json!(["goal", "tasks"])
        );
        let capabilities: Value =
            serde_json::from_str(&server.capabilities_text().await.unwrap()).unwrap();
        let inline = capabilities["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "delegation.inline")
            .unwrap();
        assert_eq!(inline["allowed"], true);
        assert!(inline["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("wisp_delegate_tasks")));

        let malformed_inline = server
            .tools_call(json!({
                "name": "wisp_delegate_tasks",
                "arguments": {}
            }))
            .await
            .unwrap();
        assert_eq!(malformed_inline["isError"], true);
        assert!(malformed_inline.to_string().contains("invalid task batch"));
        assert!(server
            .store
            .list_agent_workflows("project-a")
            .await
            .unwrap()
            .is_empty());

        drop(server);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn delegated_bridge_exposes_bounded_nested_tools_without_session_toggle() {
        let base = std::env::temp_dir().join(format!("wisp_mcp_nested_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        let app_data = base.join("app-data");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut server = BridgeServer::new(BridgeConfig {
            app_data: app_data.clone(),
            project_root: project_root.clone(),
            resource_root: None,
            project_id: "project-a".into(),
            frame_id: Some("child-frame".into()),
            allowed_tools: Some(HashSet::from([
                "wisp_delegate_tasks".into(),
                "wisp_get_delegated_result".into(),
            ])),
        })
        .await
        .unwrap();
        server.bundled_bio_tools_loaded = true;
        server.custom_mcp_tools_loaded = true;
        server
            .store
            .create_project("project-a", "A", &project_root.to_string_lossy())
            .await
            .unwrap();
        for frame_id in ["root-frame", "child-frame"] {
            server
                .store
                .create_frame(frame_id, "project-a", "Agent", "model")
                .await
                .unwrap();
        }
        server
            .store
            .set_setting(
                "acp_agent_profiles",
                &json!([{
                    "id": "nested-test",
                    "label": "Nested test ACP",
                    "command": std::env::current_exe().unwrap().to_string_lossy(),
                    "args": []
                }])
                .to_string(),
            )
            .await
            .unwrap();
        let policy = crate::delegation_runtime::dynamic_delegation_policy_for_project(
            &server.store,
            &server.active_project(),
            Some("child-frame"),
            &app_data,
        )
        .await
        .unwrap();
        assert!(policy.host.executors.iter().any(|executor| {
            executor.enabled
                && executor.executor
                    == wisp_core::AgentExecutorRef::Acp {
                        profile_id: "nested-test".into(),
                    }
        }));
        let parent_spec: wisp_core::AgentSpec = serde_json::from_value(json!({
            "agent_id": "parent",
            "name": "Parent",
            "goal": "Delegate one bounded batch",
            "role": "temporary",
            "backend": "acp",
            "prompt_template": "Use only approved delegation.",
            "permissions": {
                "tools": ["delegate_tasks", "get_delegated_result"]
            },
            "budget": {
                "max_tokens": 8000,
                "max_tool_calls": 16,
                "max_cost_microunits": 100000
            },
            "allow_delegation": true,
            "origin": {"kind": "temporary"},
            "capabilities": ["reasoning", "delegation"],
            "executor": {"kind": "acp", "profile_id": "nested-test"}
        }))
        .unwrap();
        let limits = wisp_store::AgentDelegationRootLimits {
            max_depth: 2,
            max_tasks: 2,
            max_parallel: 2,
            max_tokens: 32_000,
            max_tool_calls: 64,
            max_cost_microunits: 1_000_000,
            wall_time_secs: Some(300),
        };
        let mut root = wisp_store::AgentWorkflow::new(
            "root-workflow",
            "project-a",
            project_root.to_string_lossy().into_owned(),
            "Root",
        )
        .unwrap();
        root.frame_id = Some("root-frame".into());
        root.root_limits_json = serde_json::to_string(&limits).unwrap();
        let mut root_step = wisp_store::AgentWorkflowStep::new(
            "root-step",
            &root.id,
            0,
            "parent",
            "temporary",
            "acp",
            "Use only approved delegation.",
        )
        .unwrap();
        root_step.spec_json = serde_json::to_string(&parent_spec).unwrap();
        root_step.budget_json = serde_json::to_string(&parent_spec.budget).unwrap();
        server
            .store
            .create_agent_workflow_plan(&root, &[root_step])
            .await
            .unwrap();
        assert!(server
            .store
            .approve_agent_workflow_plan(&root.id, root.version)
            .await
            .unwrap());
        assert!(server
            .store
            .transition_agent_workflow_status(
                &root.id,
                wisp_store::AgentWorkflowStatus::Approved,
                wisp_store::AgentWorkflowStatus::Running,
            )
            .await
            .unwrap());
        let mut parent_attempt = wisp_store::AgentWorkflowAttempt::queued(
            "parent-attempt",
            &root.id,
            "root-step",
            1,
            "parent-request",
            "acp",
            "{}",
        )
        .unwrap();
        parent_attempt.allow_delegation = true;
        let wisp_store::AgentWorkflowAttemptStart::Started(parent_attempt) = server
            .store
            .try_create_started_agent_workflow_attempt(parent_attempt)
            .await
            .unwrap()
        else {
            panic!("parent attempt should start");
        };
        assert!(server
            .store
            .set_running_agent_workflow_attempt_provenance("parent-request", None, "child-frame",)
            .await
            .unwrap());

        let listed = server.tools_list().await.unwrap().to_string();
        assert!(listed.contains("wisp_delegate_tasks"));
        assert!(listed.contains("wisp_get_delegated_result"));

        let mut nested = wisp_store::AgentWorkflow::new(
            "nested-workflow",
            "project-a",
            project_root.to_string_lossy().into_owned(),
            "Nested",
        )
        .unwrap();
        nested.frame_id = Some("child-frame".into());
        nested.root_workflow_id = root.id.clone();
        nested.parent_attempt_id = Some(parent_attempt.id);
        nested.depth = 1;
        nested.root_limits_json = serde_json::to_string(&limits).unwrap();
        nested.max_parallel = 1;
        let mut leaf = wisp_store::AgentWorkflowStep::new(
            "leaf-step",
            &nested.id,
            0,
            "leaf",
            "temporary",
            "local",
            "Return evidence.",
        )
        .unwrap();
        leaf.spec_json = json!({"allow_delegation": false}).to_string();
        leaf.budget_json = json!({
            "max_tokens": 1000,
            "max_tool_calls": 1,
            "max_cost_microunits": 1
        })
        .to_string();
        server
            .store
            .create_agent_workflow_plan(&nested, &[leaf])
            .await
            .unwrap();
        let exhausted = server.tools_list().await.unwrap().to_string();
        assert!(!exhausted.contains("wisp_delegate_tasks"));
        assert!(exhausted.contains("wisp_get_delegated_result"));

        drop(server);
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn read_gateway_is_project_scoped_and_redacts_context_config() {
        let base =
            std::env::temp_dir().join(format!("wisp_mcp_read_gateway_{}", uuid::Uuid::new_v4()));
        let project_root = base.join("project");
        let app_data = base.join("app-data");
        std::fs::create_dir_all(&project_root).unwrap();
        let cfg = BridgeConfig {
            app_data,
            project_root: project_root.clone(),
            resource_root: None,
            project_id: "project-a".into(),
            frame_id: Some("frame-a".into()),
            allowed_tools: None,
        };
        let mut server = BridgeServer::new(cfg).await.unwrap();
        server
            .store
            .create_project("project-a", "A", &project_root.display().to_string())
            .await
            .unwrap();
        server
            .store
            .create_project("project-b", "B", &project_root.display().to_string())
            .await
            .unwrap();
        server
            .store
            .create_frame("frame-a", "project-a", "Agent", "model")
            .await
            .unwrap();
        server
            .store
            .create_frame("frame-b", "project-b", "Agent", "model")
            .await
            .unwrap();
        server
            .store
            .save_artifact(
                "artifact-a",
                "project-a",
                "frame-a",
                "visible.csv",
                "text/csv",
                &project_root.join("visible.csv").display().to_string(),
            )
            .await
            .unwrap();
        server
            .store
            .save_artifact(
                "artifact-b",
                "project-b",
                "frame-b",
                "hidden.csv",
                "text/csv",
                &project_root.join("hidden.csv").display().to_string(),
            )
            .await
            .unwrap();

        let memory_dir = project_root.join(".wisp").join("memory");
        std::fs::write(
            memory_dir.join("2026-07-15.md"),
            "The validated cohort contains forty-two samples.",
        )
        .unwrap();
        let memory: Value = serde_json::from_str(
            &server
                .search_memory_text(&json!({
                    "queries": [{ "text": "cohort", "kind": "exact" }],
                    "max_results": 20
                }))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(memory["queries"][0]["text"], "cohort");
        assert!(memory["results"][0]["content"]
            .as_str()
            .unwrap()
            .contains("forty-two"));
        assert!(server
            .search_memory_text(&json!({ "query": "cohort" }))
            .is_err());

        let artifacts: Value = serde_json::from_str(
            &server
                .list_artifacts_text(&json!({ "limit": 100 }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(artifacts["projectId"], "project-a");
        let rendered = artifacts.to_string();
        assert!(rendered.contains("visible.csv"));
        assert!(!rendered.contains("hidden.csv"));

        let graph: Value =
            serde_json::from_str(&server.research_graph_text().await.unwrap()).unwrap();
        assert_eq!(graph["projectId"], "project-a");
        assert_eq!(graph["graph"]["nodes"].as_array().unwrap().len(), 1);

        let mut ssh = wisp_store::ExecutionContext::new("ssh:gpu", "GPU").unwrap();
        ssh.config_json = r#"{"token":"must-not-leak"}"#.into();
        server.store.upsert_execution_context(&ssh).await.unwrap();
        let contexts = server.execution_contexts_text().await.unwrap();
        assert!(contexts.contains("ssh:gpu"));
        assert!(!contexts.contains("must-not-leak"));

        let capabilities: Value =
            serde_json::from_str(&server.capabilities_text().await.unwrap()).unwrap();
        assert_eq!(capabilities["scope"], "active_project");
        let harness_write = capabilities["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "harness.write")
            .unwrap();
        assert_eq!(harness_write["allowed"], false);
        let routed = server
            .tools_call(json!({
                "name": "wisp_get_capabilities",
                "arguments": {}
            }))
            .await
            .unwrap();
        assert_eq!(routed["isError"], false);
        assert!(routed["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("active_project"));

        drop(server);
        let _ = std::fs::remove_dir_all(base);
    }
}
