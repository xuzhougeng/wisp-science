//! Read-only project evidence for external agents. The host binds a conversation;
//! callers cannot choose another project or escape its exploration snapshot.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use wisp_llm::ToolSchema;
use wisp_store::{StateScope, Store};
use wisp_tools::{Tool, ToolEnv, ToolResult};

#[derive(Clone, Copy)]
enum Query {
    Artifacts,
    Graph,
    ExecutionContexts,
}

struct ProjectContextTool {
    store: Store,
    project: String,
    frame: String,
    query: Query,
}

/// Retains the established MCP names used by the desktop's ACP bridge.
pub fn tools(store: &Store, project: &str, frame: &str) -> Vec<Box<dyn Tool>> {
    [Query::Artifacts, Query::Graph, Query::ExecutionContexts]
        .into_iter()
        .map(|query| {
            Box::new(ProjectContextTool {
                store: store.clone(),
                project: project.into(),
                frame: frame.into(),
                query,
            }) as Box<dyn Tool>
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifacts {
    #[serde(default)]
    query: String,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArguments {}

impl ProjectContextTool {
    async fn read(&self, args: &Value, env: &dyn ToolEnv) -> Result<Value> {
        ensure!(!env.is_cancelled(), "The project query was cancelled");
        ensure!(
            env.project_id() == Some(self.project.as_str())
                && env.frame_id() == Some(self.frame.as_str()),
            "Project query context does not match its conversation"
        );
        // Resolve on each call. A missing or moved conversation cannot fall
        // back to mainline, and a branch reads only its checkpoint and overlay.
        let scope = self
            .store
            .frame_state_scope(&self.frame)
            .await?
            .context("The project query's conversation no longer exists")?;
        ensure!(
            scope.project_id() == self.project,
            "The project query's conversation moved to another project"
        );
        match self.query {
            Query::Artifacts => {
                let args: Artifacts =
                    serde_json::from_value(args.clone()).context("Invalid artifact query")?;
                let limit = args.limit.unwrap_or(20).clamp(1, 50);
                let rows = match &scope {
                    StateScope::Mainline { project_id } => {
                        self.store
                            .search_project_artifacts(project_id, &args.query, limit)
                            .await?
                    }
                    StateScope::Exploration {
                        project_id,
                        exploration_id,
                    } => self
                        .store
                        .search_exploration_artifacts(
                            project_id,
                            exploration_id,
                            &args.query,
                            limit,
                        )
                        .await?
                        .into_iter()
                        .map(|row| (row.id, row.name, row.kind, row.path, row.ts))
                        .collect(),
                };
                let artifacts: Vec<_> = rows
                    .into_iter()
                    .map(|(id, filename, content_type, storage_path, created_at)| {
                        json!({
                            "id": id, "filename": filename, "contentType": content_type,
                            "storagePath": storage_path, "createdAt": created_at,
                        })
                    })
                    .collect();
                Ok(json!({"projectId": self.project, "query": args.query, "artifacts": artifacts}))
            }
            Query::Graph => {
                let _: EmptyArguments =
                    serde_json::from_value(args.clone()).context("Invalid research graph query")?;
                let graph = self.store.research_graph_in_scope(&scope).await?;
                Ok(json!({"projectId": self.project, "graph": graph}))
            }
            Query::ExecutionContexts => {
                let _: EmptyArguments = serde_json::from_value(args.clone())
                    .context("Invalid execution context query")?;
                // The registry is global; selection is live and conversation-
                // specific. Discovery never selects a context or probes a host.
                let restricted = matches!(scope, StateScope::Exploration { .. })
                    || self
                        .store
                        .session_dispatched_from(&self.frame)
                        .await?
                        .is_some();
                let selected = self
                    .store
                    .list_session_execution_context_ids(&self.frame)
                    .await?;
                let mut contexts = Vec::new();
                for context in self.store.list_execution_contexts().await? {
                    let local = context.kind == wisp_store::ExecutionContextKind::Local;
                    let selected = local || selected.contains(&context.id);
                    if restricted && !selected {
                        continue;
                    }
                    let capabilities = serde_json::from_str(&context.capabilities_json)
                        .with_context(|| {
                            format!("Invalid saved probe capabilities for {}", context.id)
                        })?;
                    contexts.push(wisp_dto::AcpExecutionContext {
                        supported_on_host: context.kind != wisp_store::ExecutionContextKind::Wsl
                            || cfg!(windows),
                        id: context.id,
                        kind: context.kind.as_str().into(),
                        label: context.label,
                        capabilities,
                        last_probe_at: context.last_probe_at,
                        last_probe_status: context.last_probe_status,
                        last_probe_error: context.last_probe_error,
                        selected,
                    });
                }
                ensure!(
                    !env.is_cancelled(),
                    "The execution context query was cancelled"
                );
                Ok(serde_json::to_value(wisp_dto::AcpExecutionContexts {
                    project_id: self.project.clone(),
                    frame_id: self.frame.clone(),
                    restricted,
                    contexts,
                })?)
            }
        }
    }
}

#[async_trait::async_trait]
impl Tool for ProjectContextTool {
    fn name(&self) -> &str {
        match self.query {
            Query::Artifacts => "wisp_list_artifacts",
            Query::Graph => "wisp_get_research_graph",
            Query::ExecutionContexts => "wisp_list_execution_contexts",
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn schema(&self) -> ToolSchema {
        let (description, parameters) = match self.query {
            Query::Artifacts => ("List persisted artifacts visible to the current Wisp conversation, optionally filtering by filename.", json!({
                "type":"object", "properties": {
                    "query":{"type":"string", "description":"Optional filename substring"},
                    "limit":{"type":"integer", "minimum":1, "maximum":50, "default":20}
                }, "additionalProperties":false
            })),
            Query::Graph => ("Read the current Wisp conversation's research graph (nodes and edges), within its project and exploration scope.", json!({
                "type":"object", "properties":{}, "additionalProperties":false
            })),
            Query::ExecutionContexts => ("List registered Wisp execution contexts, saved probe capabilities and status, conversation selection and host support without connection configuration. Subtasks and explorations see only Local and their selected remote contexts. This does not connect, probe, select or authorize execution; remote Runs require selection and their normal checks.", json!({
                "type":"object", "properties":{}, "additionalProperties":false
            })),
        };
        ToolSchema::new(self.name(), description, parameters)
    }
    fn preview(&self, args: &Value) -> String {
        args.get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into()
    }
    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        match self.read(args, env).await {
            Ok(value) => ToolResult::ok(value.to_string()),
            Err(error) => ToolResult::fail(error.to_string()),
        }
    }
}
