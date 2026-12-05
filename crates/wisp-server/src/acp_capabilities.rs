//! Capability discovery for an ordinary ACP conversation. The report describes
//! its actual offer and uses the dispatch gate, without executing any tool.
use std::sync::{Arc, Weak};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use wisp_dto::{
    AcpBridgeCapabilities, AcpBridgeCapability, AcpBridgeHiddenTools, AcpBridgeToolAccess,
    AcpBridgeToolStatus as Status,
};
use wisp_tools::{Approval, Tool, ToolEnv, ToolResult};

use crate::{delegation, Server};

pub(crate) const NAME: &str = "wisp_get_capabilities";

struct OfferedTool {
    name: String,
    read_only: bool,
    minimum_approval: Approval,
}

impl OfferedTool {
    fn from(tool: &dyn Tool) -> Self {
        Self {
            name: tool.name().into(),
            read_only: tool.read_only(),
            minimum_approval: tool.minimum_approval(),
        }
    }

    async fn access(&self, env: &dyn ToolEnv) -> AcpBridgeToolAccess {
        let (status, reason) =
            match wisp_tools::tool_access(&self.name, self.read_only, self.minimum_approval, env)
                .await
            {
                Ok(Approval::Allow) => (Status::Available, None),
                Ok(Approval::Ask) => (Status::ApprovalRequired, None),
                Ok(Approval::Deny) => (Status::Blocked, Some("The tool is denied".into())),
                Err(reason) => (Status::Blocked, Some(reason)),
            };
        AcpBridgeToolAccess {
            name: self.name.clone(),
            read_only: self.read_only,
            status,
            reason,
        }
    }
}

struct CapabilitiesTool {
    server: Weak<crate::Inner>,
    project: String,
    frame: String,
    listed: Vec<OfferedTool>,
    hidden: Vec<OfferedTool>,
}

/// Called after the ordinary conversation's offer is assembled. Workflow ACP
/// children keep their approved Run-only allowlist and do not get this tool.
pub(crate) fn tool(
    server: &Server,
    project: &str,
    frame: &str,
    listed: &[Box<dyn Tool>],
    hidden: &[Box<dyn Tool>],
) -> Box<dyn Tool> {
    let mut listed: Vec<_> = listed
        .iter()
        .map(|tool| OfferedTool::from(tool.as_ref()))
        .collect();
    listed.push(OfferedTool {
        name: NAME.into(),
        read_only: true,
        minimum_approval: Approval::Allow,
    });
    listed.sort_by(|a, b| a.name.cmp(&b.name));
    Box::new(CapabilitiesTool {
        server: Arc::downgrade(&server.0),
        project: project.into(),
        frame: frame.into(),
        listed,
        hidden: hidden
            .iter()
            .map(|tool| OfferedTool::from(tool.as_ref()))
            .collect(),
    })
}

fn callable(status: Status) -> bool {
    matches!(status, Status::Available | Status::ApprovalRequired)
}

fn group(
    name: &str,
    tools: Vec<&AcpBridgeToolAccess>,
    policy: &str,
    absent: &str,
) -> AcpBridgeCapability {
    let allowed = tools.iter().any(|tool| callable(tool.status));
    let reason = if tools.is_empty() {
        Some(absent.into())
    } else if !allowed {
        Some(
            "The offered tools are blocked or unavailable; see toolAccess for their reasons."
                .into(),
        )
    } else {
        None
    };
    AcpBridgeCapability {
        name: name.into(),
        allowed,
        tools: tools.iter().map(|tool| tool.name.clone()).collect(),
        reason,
        policy: policy.into(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {}

impl CapabilitiesTool {
    async fn report(&self, args: &Value, env: &dyn ToolEnv) -> Result<AcpBridgeCapabilities> {
        let _: Arguments =
            serde_json::from_value(args.clone()).context("Invalid capability query")?;
        ensure!(!env.is_cancelled(), "The capability query was cancelled");
        ensure!(
            env.project_id() == Some(self.project.as_str())
                && env.frame_id() == Some(self.frame.as_str()),
            "Capability query context does not match its conversation"
        );
        let server = self
            .server
            .upgrade()
            .map(Server)
            .context("The capability host is no longer available")?;
        let scope = server
            .0
            .store
            .frame_state_scope(&self.frame)
            .await?
            .context("The capability query's conversation no longer exists")?;
        ensure!(
            scope.project_id() == self.project,
            "The capability query's conversation moved to another project"
        );
        let exploration_id = match scope {
            wisp_store::StateScope::Exploration { exploration_id, .. } => Some(exploration_id),
            _ => None,
        };
        let mut access = Vec::with_capacity(self.listed.len());
        for tool in &self.listed {
            let mut state = tool.access(env).await;
            if matches!(
                tool.name.as_str(),
                delegation::DELEGATE | crate::workflows::RUN_SELECTED
            ) && callable(state.status)
            {
                let reason = if exploration_id.is_some() {
                    Some("Task delegation is not available inside an exploration".into())
                } else if tool.name == delegation::DELEGATE {
                    let (_, policy) = server
                        .delegation_policy(&self.frame)
                        .await
                        .map_err(anyhow::Error::msg)?;
                    (!policy.models.iter().any(|model| model.enabled)).then(||
                        "Configure a native worker or conversation model before delegating agent tasks".into())
                } else {
                    // A selected saved template can use only ACP executors,
                    // so a native model is not a prerequisite for this tool.
                    None
                };
                if let Some(reason) = reason {
                    state.status = Status::Unavailable;
                    state.reason = Some(reason);
                }
            }
            access.push(state);
        }
        let mut hidden = AcpBridgeHiddenTools {
            offered: self.hidden.len(),
            ..Default::default()
        };
        for tool in &self.hidden {
            match tool.access(env).await.status {
                Status::Available => hidden.available += 1,
                Status::ApprovalRequired => hidden.approval_required += 1,
                _ => hidden.blocked += 1,
            }
        }
        let select = |names: &[&str]| {
            access
                .iter()
                .filter(|tool| names.contains(&tool.name.as_str()))
                .collect()
        };
        let absent = "These tools are not offered to this conversation in the current turn.";
        let mut capabilities = vec![
            group("skills.read", select(&["list_skill_catalog", "search_skills", "use_skill"]), "Read the enabled skill catalog and instructions.", absent),
            group("memory.read", select(&["search_memory"]), "Read project memory while memory is enabled.", "Memory search is disabled or not offered in this turn."),
            group("artifacts.read", select(&["wisp_list_artifacts"]), "Read the conversation's project or exploration artifact scope.", absent),
            group("research_graph.read", select(&["wisp_get_research_graph"]), "Read the conversation's project or exploration research graph.", absent),
            group("execution_contexts.read", select(&["wisp_list_execution_contexts"]), "Read registered context metadata and live session selection without connection configuration or probing hosts. Subtasks and explorations see only Local and selected remotes; remote Runs still require selection and normal checks.", absent),
            group("runs.read", select(&["get_run", "monitor_run"]), "Read and monitor persisted Runs.", absent),
            group("runs.execute", select(&["run_in_context", "cancel_run"]), "Native approvals, context permissions and command checks apply.", absent),
            group("runs.harvest", select(&["harvest_run"]), "Harvest Run outputs through native artifact services.", absent),
            group("media.image", select(&["generate_image"]), "Use the configured image profile; writes versioned artifacts.", "No enabled image profile with usable credentials was offered."),
            group("media.video", select(&["generate_video"]), "Use the configured video profile; writes versioned artifacts.", "No enabled video profile with usable credentials was offered."),
            group("browser.external", access.iter().filter(|tool| tool.name.starts_with("web_") || tool.name.starts_with("browser_")).collect(), "Controls an external browser through its extension. Sharing a user tab requires its own explicit consent.", "The external browser bridge is not enabled for this turn."),
            group("delegation.inline", select(&[delegation::DELEGATE]), "Bounded native workers with task dependencies and native approval cards; foreground cancellation stops children and saves their results.", absent),
            group("workflows.selected", select(&[crate::workflows::RUN_SELECTED]), "Run a saved workflow explicitly attached to the current message, with its exact revision and host-owned model/ACP bindings, graph and limits. Review-all templates always ask for approval. Executor availability is checked for the selected template; ACP-only workflows need no native model. Returns a background batch with later result delivery.", absent),
            group("delegation.results", select(&[delegation::RESULT]), "Read full results only from this conversation's batches.", absent),
            group("questions.ask", select(&["ask_user"]), "Structured questions returned inside the ACP tool call.", absent),
        ];
        capabilities.push(AcpBridgeCapability {
            name: "scientific_mcp".into(),
            allowed: hidden.available + hidden.approval_required > 0,
            tools: if hidden.offered > 0 {vec!["wisp_search_tools".into(), "wisp_use_tool".into()]} else {vec![]},
            reason: if hidden.offered == 0 {Some("No connector or user MCP tools are offered in this turn.".into())}
                else if hidden.available + hidden.approval_required == 0 {Some("All offered connector and user MCP tools are blocked by this turn's policy.".into())} else {None},
            policy: "Search discovers schemas; execution uses each target tool's own policy and approvals. Hidden tool names and schemas remain behind search.".into(),
        });
        capabilities.push(AcpBridgeCapability {
            name: "references.resource_links".into(), allowed: true, tools: vec![], reason: None,
            policy: "User-attached project files and visible artifact references are delivered as deduplicated file resource links in the ACP prompt, with workspace confinement and existence checks. Other composer references are resolved as host text; conversation/project evidence uses the cancellable Reader and requires a configured Reader model. This is prompt input, not a file-read tool or permission grant.".into(),
        });
        for (name, reason) in [
            ("harness.write", "Direct memory/graph/artifact record editing and persistent REPL execution are not offered by this bridge; Run and media tools retain their own scoped writes."),
            ("delegation.sustained", "Sustained subagent control is not offered by the native ACP bridge."),
            ("mcp_apps.render", "Interactive HTML/JavaScript MCP Apps require an embedded WebView and are unsupported in GPUI."),
            ("documents.browser_render", "Full browser-based document rendering requires an embedded WebView and is unsupported in GPUI."),
        ] {
            capabilities.push(group(name, vec![], "Not available through this native ACP bridge.", reason));
        }
        ensure!(!env.is_cancelled(), "The capability query was cancelled");
        Ok(AcpBridgeCapabilities {
            schema_version: 1, project_id: self.project.clone(), frame_id: self.frame.clone(),
            turn_id: env.turn_id().map(str::to_owned), actor: "acp_agent".into(), scope: "active_project".into(),
            exploration_id, capabilities, tool_access: access, hidden_tools: hidden,
            policy: "This report covers Wisp-owned tools offered for the active turn, not the ACP agent's own tools. Approval-required tools can ask natively. Available tools still enforce argument, resource, context and explicit-consent checks. Configuration changes rebuild the offer on the next prompt. This query does not run tools or grant permission.".into(),
        })
    }
}

#[async_trait::async_trait]
impl Tool for CapabilitiesTool {
    fn name(&self) -> &str {
        NAME
    }
    fn read_only(&self) -> bool {
        true
    }
    fn schema(&self) -> wisp_llm::ToolSchema {
        wisp_llm::ToolSchema::new(NAME, "Describe this ACP conversation's actual Wisp tools, native policy gates and unsupported capabilities. Does not execute tools or grant permission.", json!({"type":"object","properties":{},"additionalProperties":false}))
    }
    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        match self.report(args, env).await {
            Ok(report) => {
                ToolResult::ok(serde_json::to_string(&report).expect("capability DTO is JSON data"))
            }
            Err(error) => ToolResult::fail(error.to_string()),
        }
    }
}
