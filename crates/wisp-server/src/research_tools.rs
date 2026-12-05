//! Exact connector snapshots behind delegated research capabilities.
//! Discovery reads configuration only. Connections start after task approval.

use anyhow::{bail, ensure, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};
use wisp_core::research_connectors::{snapshot_connector, ConnectorClass, ConnectorResource};
use wisp_core::{AgentSpec, CapabilityRegistry, DelegationHostPolicy, ExecutorFeature};

use crate::{
    mcp::{McpServer, McpTransport},
    Server,
};

pub(crate) struct Catalog {
    entries: Vec<Entry>,
    route: String,
}

struct Entry {
    resource: ConnectorResource,
    source: Source,
}

enum Source {
    Native(String),
    Saved(McpServer),
    Plugin(McpServer, crate::mcp::Credentials),
}

fn fingerprint(value: &impl serde::Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("connector metadata"))
    )
}

impl Catalog {
    pub async fn discover(server: &Server, project: &str) -> Result<Self> {
        let _access = server.0.mcp_access.read().await;
        let disabled = crate::runtime::disabled_connectors(&server.0.store).await;
        let route = crate::network::load(&server.0.store).await.mcp_proxy_url;
        let mut domains = BTreeMap::<String, Vec<String>>::new();
        for (domain, schema) in wisp_bio::catalog() {
            if !disabled.contains(domain) {
                domains
                    .entry(domain.into())
                    .or_default()
                    .push(schema.function.name);
            }
        }
        let mut entries: Vec<Entry> = domains
            .into_iter()
            .map(|(domain, tools)| Entry {
                resource: ConnectorResource {
                    id: domain.clone(),
                    class: ConnectorClass::bundled(&domain),
                    fingerprint: fingerprint(&(&domain, tools, &route)),
                },
                source: Source::Native(domain),
            })
            .collect();
        for connection in crate::mcp::load(&server.0.store)
            .await
            .into_iter()
            .filter(|s| s.enabled)
        {
            let digest = server.mcp_authority_fingerprint(&connection).await;
            entries.push(Entry {
                resource: ConnectorResource {
                    id: connection.id.clone(),
                    class: ConnectorClass::External,
                    fingerprint: fingerprint(&(&connection, &route, digest)),
                },
                source: Source::Saved(connection),
            });
        }
        let (plugins, _) = crate::plugins::enabled_launches(&server.0.store, project).await;
        let installed = server
            .0
            .store
            .list_enabled_plugin_installations(project)
            .await?;
        for launch in plugins {
            let installation = installed
                .iter()
                .find(|installation| {
                    launch
                        .id
                        .starts_with(&format!("plugin:{}:", installation.plugin_id))
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("Plugin configuration changed; draft the workflow again")
                })?;
            let digest = fingerprint(&(
                &launch.id,
                &launch.name,
                &launch.command,
                &launch.args,
                &launch.env,
                &launch.cwd,
                &launch.root,
                &route,
                &installation.version,
                &installation.archive_sha256,
            ));
            let resource = ConnectorResource {
                id: launch.id.clone(),
                class: ConnectorClass::External,
                fingerprint: digest,
            };
            let connection = McpServer {
                id: launch.id,
                name: launch.name,
                enabled: true,
                transport: McpTransport::Stdio {
                    command: launch.command.to_string_lossy().into(),
                    args: launch.args,
                    cwd: None,
                },
                env: vec![],
                headers: vec![],
                proxy: String::new(),
                oauth: false,
            };
            let credentials = crate::mcp::Credentials {
                env: launch.env.into_iter().collect(),
                plugin: Some((launch.cwd, launch.root)),
                ..Default::default()
            };
            entries.push(Entry {
                resource,
                source: Source::Plugin(connection, credentials),
            });
        }
        entries.sort_by(|a, b| a.resource.id.cmp(&b.resource.id));
        ensure!(
            !entries
                .windows(2)
                .any(|pair| pair[0].resource.id == pair[1].resource.id),
            "Research connectors have duplicate IDs"
        );
        Ok(Self { entries, route })
    }

    /// Extend the common capability catalog with immutable connector grants.
    /// The core resolver narrows these by the specialist and nested ceiling.
    pub fn policy(&self, host: &mut DelegationHostPolicy) -> Result<CapabilityRegistry> {
        let base = CapabilityRegistry::builtins();
        let mut definitions = base.definitions();
        let revision = fingerprint(&self.entries.iter().map(|e| &e.resource).collect::<Vec<_>>());
        let mut network = false;
        let mut literature = false;
        for class in [ConnectorClass::Literature, ConnectorClass::External] {
            let resources: Vec<_> = self
                .entries
                .iter()
                .filter(|e| e.resource.class == class)
                .collect();
            if resources.is_empty() {
                continue;
            }
            let id = class.capability();
            let definition = definitions
                .iter_mut()
                .find(|d| d.id == id)
                .expect("research capability");
            definition.required_connectors.clear();
            definition.revision = 2;
            definition.permissions.tools = resources
                .iter()
                .map(|e| e.resource.snapshot_token())
                .collect();
            host.enabled_capabilities.push(id.into());
            host.permission_ceiling
                .tools
                .extend(definition.permissions.tools.clone());
            network = true;
            literature |= class == ConnectorClass::Literature;
        }
        if network {
            host.permission_ceiling.network = true;
        }
        for executor in &mut host.executors {
            if network {
                executor.features.push(ExecutorFeature::NetworkAccess);
            }
            if literature {
                executor.features.push(ExecutorFeature::LiteratureAccess);
            }
        }
        host.revision.push_str(&format!(";research:{revision}"));
        Ok(CapabilityRegistry::new(
            format!("{};research:{revision}", base.revision()),
            definitions,
        )?)
    }

    fn granted(&self, spec: &AgentSpec) -> Result<Vec<&Entry>> {
        let mut granted = Vec::new();
        for token in spec
            .permissions
            .tools
            .iter()
            .filter(|name| snapshot_connector(name).is_some())
        {
            ensure!(
                spec.permissions.network,
                "Research tools require the task's network grant"
            );
            let entry = self
                .entries
                .iter()
                .find(|entry| entry.resource.snapshot_token() == *token)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Research connector configuration changed; draft the workflow again"
                    )
                })?;
            ensure!(
                spec.capabilities
                    .iter()
                    .any(|id| id == entry.resource.class.capability()),
                "A connector has no matching task capability"
            );
            granted.push(entry);
        }
        for class in [ConnectorClass::Literature, ConnectorClass::External] {
            if spec.capabilities.iter().any(|id| id == class.capability()) {
                ensure!(
                    granted.iter().any(|entry| entry.resource.class == class),
                    "{} has no enabled connector allowed by this task",
                    class.capability()
                );
            }
        }
        Ok(granted)
    }

    pub async fn tools(
        &self,
        server: &Server,
        spec: &AgentSpec,
    ) -> Result<Vec<Box<dyn wisp_tools::Tool>>> {
        let _access = server.0.mcp_access.read().await;
        let granted = self.granted(spec)?;
        ensure!(
            self.route == crate::network::load(&server.0.store).await.mcp_proxy_url,
            "Research connector route changed; draft the workflow again"
        );
        let native: HashSet<&str> = granted
            .iter()
            .filter_map(|entry| match &entry.source {
                Source::Native(domain) => Some(domain.as_str()),
                _ => None,
            })
            .collect();
        let mut tools = Vec::new();
        if !native.is_empty() {
            let keys = server.service_keys().await;
            let client = Arc::new(wisp_bio::NativeBio::with_proxy(&keys, &self.route)?);
            tools.extend(wisp_bio::tools(client).into_iter().filter(|tool| {
                wisp_bio::domain_for_tool(tool.name()).is_some_and(|domain| native.contains(domain))
            }));
        }
        for entry in granted {
            let (connection, credentials) = match &entry.source {
                Source::Native(_) => continue,
                Source::Saved(connection) => {
                    let digest = server.mcp_authority_fingerprint(connection).await;
                    ensure!(
                        fingerprint(&(connection, &self.route, digest))
                            == entry.resource.fingerprint,
                        "Research connector credentials changed; draft the workflow again"
                    );
                    (connection, server.mcp_credentials(connection).await)
                }
                Source::Plugin(connection, credentials) => (connection, credentials.clone()),
            };
            // set_network holds the matching write guard, keeping the inherited
            // route stable while connecting. Preserve blank (system route) vs
            // `none` (direct), and reuse ordinary turns' identical connections.
            let offered = server
                .0
                .mcp
                .tools(
                    std::slice::from_ref(connection),
                    |_| credentials.clone(),
                    None,
                )
                .await;
            ensure!(
                !offered.is_empty(),
                "Research connector '{}' could not provide tools; check Connections",
                connection.name
            );
            for tool in offered {
                if tools.iter().any(|kept| kept.name() == tool.name()) {
                    bail!("Research connectors offer the same tool name '{}'; give the connections distinct names", tool.name());
                }
                tools.push(tool);
            }
        }
        Ok(tools)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use wisp_core::{DelegatedTaskProposal, SpecialistSnapshot};

    fn proposal(capability: &str, connectors: Option<Vec<String>>) -> DelegatedTaskProposal {
        let mut task: DelegatedTaskProposal = serde_json::from_value(json!({
            "id":"research", "instruction":"Inspect sources", "capabilities":[capability]
        }))
        .unwrap();
        task.specialist = Some(SpecialistSnapshot {
            id: "expert".into(),
            name: "Expert".into(),
            instructions: String::new(),
            model_id: None,
            skills: None,
            connectors,
        });
        task
    }

    async fn server(root: &std::path::Path) -> Server {
        Server::open_with_models(
            crate::tests::config(root),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap()
    }

    async fn spec(server: &Server, capability: &str, ids: &[&str]) -> AgentSpec {
        let (registry, host) = server.delegation_policy("").await.unwrap();
        registry
            .resolve_task(
                proposal(
                    capability,
                    Some(ids.iter().map(|id| (*id).into()).collect()),
                ),
                &host,
            )
            .unwrap()
            .spec()
            .clone()
    }

    fn connection(id: &str, url: &str) -> McpServer {
        McpServer {
            id: id.into(),
            name: id.into(),
            enabled: true,
            transport: McpTransport::Http { url: url.into() },
            env: vec![],
            headers: vec![],
            proxy: "none".into(),
            oauth: false,
        }
    }

    #[tokio::test]
    async fn research_catalog_discovery_is_offline_and_native_tools_respect_exact_grants() {
        let temp = tempfile::tempdir().unwrap();
        let server = server(temp.path()).await;
        let poison = connection("unselected", "http://127.0.0.1:1/mcp");
        server
            .0
            .store
            .set_setting(
                "desktop.mcp_servers",
                &serde_json::to_string(&[poison]).unwrap(),
            )
            .await
            .unwrap();
        let catalog = Catalog::discover(&server, "local").await.unwrap();
        let approved = spec(&server, "literature_search", &["pubmed"]).await;
        let tools = catalog.tools(&server, &approved).await.unwrap();
        assert!(!tools.is_empty());
        assert!(tools
            .iter()
            .all(|tool| wisp_bio::domain_for_tool(tool.name()) == Some("pubmed")));
        assert!(
            server.0.mcp.error("unselected").is_none(),
            "unselected MCP must never connect"
        );
        let (registry, host) = server.delegation_policy("").await.unwrap();
        assert!(registry
            .resolve_task(proposal("literature_search", Some(vec![])), &host)
            .is_err());
        assert!(registry
            .resolve_task(
                proposal("literature_search", Some(vec!["unselected".into()])),
                &host
            )
            .is_err());
        let plan = registry
            .resolve_plan(
                "Research",
                wisp_core::DelegationMode::Automatic,
                1,
                vec![proposal("literature_search", Some(vec!["pubmed".into()]))],
                &host,
            )
            .unwrap()
            .into_plan();
        assert!(
            plan.requires_confirmation,
            "network grants require review even under auto-safe"
        );
        server
            .0
            .store
            .set_setting(crate::runtime::DISABLED_CONNECTORS, "[\"pubmed\"]")
            .await
            .unwrap();
        let changed = Catalog::discover(&server, "local").await.unwrap();
        assert!(changed.granted(&approved).is_err());
        let (registry, host) = server.delegation_policy("").await.unwrap();
        assert!(registry.validate_resolved_spec(&approved, &host).is_err());
        assert!(registry
            .resolve_task(
                proposal("literature_search", Some(vec!["pubmed".into()])),
                &host
            )
            .is_err());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn research_plugin_grants_are_project_scoped_and_include_installed_content() {
        let temp = tempfile::tempdir().unwrap();
        let server = server(temp.path()).await;
        let package = temp.path().join("plugin");
        std::fs::create_dir_all(package.join(".claude-plugin")).unwrap();
        std::fs::write(
            package.join(".claude-plugin/plugin.json"),
            r#"{"name":"research","version":"1.0.0"}"#,
        )
        .unwrap();
        std::fs::write(
            package.join(".mcp.json"),
            r#"{"lookup":{"command":"${CLAUDE_PLUGIN_ROOT}/peer"}}"#,
        )
        .unwrap();
        std::fs::write(package.join("peer"), "This fixture must never execute").unwrap();
        server.install_plugin(&package).await.unwrap();
        server
            .set_plugin_enabled(crate::PROJECT, "research", "1.0.0", true)
            .await
            .unwrap();
        let catalog = Catalog::discover(&server, crate::PROJECT).await.unwrap();
        let id = "plugin:research:lookup";
        let (registry, host) = server
            .policy_for_project(
                "",
                Some(crate::PROJECT),
                Default::default(),
                Default::default(),
            )
            .await
            .unwrap();
        let approved = registry
            .resolve_task(proposal("external_research", Some(vec![id.into()])), &host)
            .unwrap();
        assert_eq!(catalog.granted(approved.spec()).unwrap().len(), 1);
        let elsewhere = Catalog::discover(&server, "another-project").await.unwrap();
        assert!(elsewhere.granted(approved.spec()).is_err());
        // Reinstalling changed content under the same ID/version revokes the snapshot.
        std::fs::write(
            package.join("peer"),
            "Different content, still never executed",
        )
        .unwrap();
        server.install_plugin(&package).await.unwrap();
        let changed = Catalog::discover(&server, crate::PROJECT).await.unwrap();
        assert!(changed.granted(approved.spec()).is_err());
        assert!(server.0.mcp.error(id).is_none());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn research_workflow_execution_offers_only_approved_native_connectors() {
        use std::sync::Mutex;
        use wisp_llm::{Completion, Message, Provider, StreamSink, ToolSchema};
        struct Inspect(Arc<Mutex<Vec<Vec<String>>>>);
        #[async_trait::async_trait]
        impl Provider for Inspect {
            fn name(&self) -> &str {
                "offline"
            }
            fn model(&self) -> &str {
                "offline"
            }
            async fn complete(
                &self,
                _: &[Message],
                _: &[ToolSchema],
            ) -> wisp_llm::Result<Completion> {
                Ok(Completion {
                    content: r#"{"summary":"inspected"}"#.into(),
                    finish_reason: Some("stop".into()),
                    ..Default::default()
                })
            }
            async fn stream(
                &self,
                messages: &[Message],
                tools: &[ToolSchema],
                sink: &mut dyn StreamSink,
            ) -> wisp_llm::Result<Completion> {
                if messages
                    .iter()
                    .any(|m| m.content.as_text().contains("Controlled Agent task"))
                {
                    assert_eq!(
                        tools
                            .iter()
                            .map(|t| t.function.name.as_str())
                            .collect::<Vec<_>>(),
                        ["search_mcp_tools", "use_mcp_tool"]
                    );
                    if let Some(result) = messages
                        .iter()
                        .rev()
                        .find(|m| m.role == wisp_llm::Role::Tool)
                    {
                        let catalog: Value =
                            serde_json::from_str(&result.content.as_text()).unwrap();
                        let names = catalog["results"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|tool| tool["tool_name"].as_str().unwrap().to_owned())
                            .collect();
                        assert_eq!(
                            catalog["total_hidden_tools"].as_u64().unwrap() as usize,
                            catalog["results"].as_array().unwrap().len()
                        );
                        self.0.lock().unwrap().push(names);
                    } else {
                        return Ok(Completion {
                            tool_calls: vec![wisp_llm::ToolCall {
                                id: "discover".into(),
                                kind: "function".into(),
                                function: wisp_llm::FunctionCall {
                                    name: "search_mcp_tools".into(),
                                    arguments: json!({"query":"*","limit":10}).to_string(),
                                },
                            }],
                            finish_reason: Some("tool_calls".into()),
                            ..Default::default()
                        });
                    }
                }
                let completion = self.complete(messages, tools).await?;
                sink.on_text(&completion.content);
                Ok(completion)
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            Arc::new(move |_| Box::new(Inspect(record.clone()))),
        )
        .await
        .unwrap();
        server.0.store.set_setting("specialists", &json!([{"id":"expert","name":"Expert","instructions":"Use primary sources","connectors":["pubmed"]}]).to_string()).await.unwrap();
        server
            .0
            .store
            .set_setting(
                "desktop.mcp_servers",
                &serde_json::to_string(&[connection("unselected", "http://127.0.0.1:1/mcp")])
                    .unwrap(),
            )
            .await
            .unwrap();
        let saved = server
            .save_workflow(crate::desktop::Workflow {
                id: String::new(),
                name: "Research".into(),
                description: String::new(),
                goal: "Inspect sources".into(),
                context: String::new(),
                conversion: None,
                approval: crate::desktop::WorkflowApproval::AutoSafe,
                tasks: vec![crate::desktop::WorkflowTask {
                    title: "Research".into(),
                    instructions: "Inspect advertised tools".into(),
                    capabilities: vec!["literature_search".into()],
                    agent: crate::desktop::WorkflowAgentSettings {
                        expert: Some("expert".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                }],
            })
            .await
            .unwrap();
        let draft = server
            .draft_workflow(crate::PROJECT, &saved.last().unwrap().id)
            .await
            .unwrap();
        assert!(!draft.started);
        assert!(seen.lock().unwrap().is_empty());
        server
            .approve_delegated_batch(&draft.session, &draft.batch)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let batches = server
                    .delegated_batches(crate::PROJECT, &draft.session)
                    .await
                    .unwrap();
                if !batches[0].running() && batches[0].status != "draft" {
                    assert_eq!(batches[0].status, "succeeded", "{batches:?}");
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let names = seen.lock().unwrap().clone();
        assert!(!names.is_empty());
        assert!(
            names.iter().all(|names| !names.is_empty()
                && names
                    .iter()
                    .all(|name| wisp_bio::domain_for_tool(name) == Some("pubmed"))),
            "{names:?}"
        );
        assert!(server.0.mcp.error("unselected").is_none());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn research_mcp_connects_only_after_grant_and_rejects_changed_configuration() {
        use axum::{response::IntoResponse, routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let heard = hits.clone();
        let app = Router::new().route("/mcp", post(move |Json(body): Json<Value>| {
            let heard = heard.clone();
            async move {
                heard.fetch_add(1, Ordering::Relaxed);
                let Some(id) = body.get("id") else { return axum::http::StatusCode::ACCEPTED.into_response() };
                let result = match body["method"].as_str().unwrap_or_default() {
                    "initialize" => json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}),
                    "tools/list" => json!({"tools":[{"name":"lookup","description":"Offline lookup","inputSchema":{"type":"object"}}]}),
                    _ => json!({}),
                };
                Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut selected = connection(
            "selected",
            &format!("http://{}/mcp", listener.local_addr().unwrap()),
        );
        selected.proxy.clear();
        let peer = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let server = server(temp.path()).await;
        server
            .set_network(wisp_dto::NetworkSettings {
                mcp_proxy_url: "none".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let poison = connection("unselected", "http://127.0.0.1:1/mcp");
        server
            .0
            .store
            .set_setting(
                "desktop.mcp_servers",
                &serde_json::to_string(&[selected.clone(), poison.clone()]).unwrap(),
            )
            .await
            .unwrap();
        let catalog = Catalog::discover(&server, "local").await.unwrap();
        let approved = spec(&server, "external_research", &["selected"]).await;
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        let ordinary = server
            .0
            .mcp
            .client(&selected, Default::default())
            .await
            .unwrap();
        let tools = catalog.tools(&server, &approved).await.unwrap();
        let reused = server
            .0
            .mcp
            .client(&selected, Default::default())
            .await
            .unwrap();
        assert!(
            Arc::ptr_eq(&ordinary, &reused),
            "approved tasks must reuse an unchanged connection"
        );
        assert_eq!(
            tools.iter().map(|t| t.name()).collect::<Vec<_>>(),
            ["selected__lookup"]
        );
        assert!(hits.load(Ordering::Relaxed) > 0);
        assert!(server.0.mcp.error("unselected").is_none());
        let mut revoked = approved.clone();
        revoked.permissions.network = false;
        assert!(catalog.tools(&server, &revoked).await.is_err());
        let before = hits.load(Ordering::Relaxed);
        let mut edited = selected;
        edited.name = "Changed".into();
        server
            .0
            .store
            .set_setting(
                "desktop.mcp_servers",
                &serde_json::to_string(&[edited, poison]).unwrap(),
            )
            .await
            .unwrap();
        let changed = Catalog::discover(&server, "local").await.unwrap();
        assert!(changed.tools(&server, &approved).await.is_err());
        assert_eq!(hits.load(Ordering::Relaxed), before);
        server
            .set_network(wisp_dto::NetworkSettings::default())
            .await
            .unwrap();
        assert!(catalog.tools(&server, &approved).await.is_err());
        assert_eq!(hits.load(Ordering::Relaxed), before);
        server.shutdown().await;
        peer.abort();
    }
}
