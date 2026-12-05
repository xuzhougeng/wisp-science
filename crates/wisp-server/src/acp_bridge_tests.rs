use super::*;
use crate::output::{ServerOutput, Session};
use std::sync::atomic::AtomicUsize;
use wisp_tools::{Approval, ConfirmDecision, ToolEnv, ToolEvent, ToolResult};

pub(crate) fn output(server: &crate::Server, frame: &str, turn: &str) -> Arc<ServerOutput> {
    let session = server.session(frame);
    {
        let mut live = session.live.lock().unwrap();
        live.running = true;
        live.turn_id = turn.into();
    }
    session.cancel.store(false, Ordering::Relaxed);
    Arc::new(ServerOutput {
        session,
        frame: frame.into(),
        project: crate::PROJECT.into(),
        turn: turn.into(),
        tool_context: None,
        persist: tokio::sync::mpsc::unbounded_channel().0,
        full_access: false,
        plan_mode: false,
        always: Default::default(),
        lab_mail: false,
        write_locked: false,
        isolation: None,
        approvals: Default::default(),
        hooks: Default::default(),
    })
}

struct Probe {
    ran: Arc<AtomicUsize>,
    mutate: bool,
}
#[async_trait::async_trait]
impl Tool for Probe {
    fn name(&self) -> &str {
        "bridge_probe"
    }
    fn schema(&self) -> wisp_llm::ToolSchema {
        wisp_llm::ToolSchema::new(self.name(), "Probe", json!({"type":"object"}))
    }
    fn preview(&self, _: &Value) -> String {
        "probe preview".into()
    }
    fn read_only(&self) -> bool {
        !self.mutate
    }
    fn minimum_approval(&self) -> Approval {
        if self.mutate {
            Approval::Ask
        } else {
            Approval::Allow
        }
    }
    async fn run(&self, _: &Value, env: &dyn ToolEnv) -> ToolResult {
        self.ran.fetch_add(1, Ordering::Relaxed);
        env.emit(ToolEvent::FileChanged {
            path: "probe-result.txt".into(),
        })
        .await;
        ToolResult::ok(
            json!({"root":env.project_root(), "project":env.project_id(),
            "frame":env.frame_id(), "turn":env.turn_id(), "cancelled":env.is_cancelled()})
            .to_string(),
        )
    }
}

async fn fixture(
    mutate: bool,
) -> (
    crate::Server,
    Arc<Bridge>,
    Arc<ServerOutput>,
    Arc<AtomicUsize>,
    tempfile::TempDir,
) {
    let temp = tempfile::tempdir().unwrap();
    let server = crate::Server::open_with_models(
        crate::tests::config(temp.path()),
        crate::tests::models(Arc::default(), false),
    )
    .await
    .unwrap();
    let out = output(&server, "frame-a", "turn-a");
    let bridge = server.bridge().await.unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    bridge.offer(
        "test",
        temp.path(),
        vec![Box::new(Probe {
            ran: ran.clone(),
            mutate,
        })],
        vec![],
    );
    (server, bridge, out, ran, temp)
}

async fn call(bridge: &Bridge, args: Value) -> Value {
    let offer = bridge.offers.lock().unwrap()["test"].clone();
    reply(&offer, &json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":"bridge_probe", "arguments":args}})).await.unwrap()
}
async fn wait_for(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !predicate() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn project_query(bridge: &Bridge, name: &str, args: Value) -> Value {
    let offer = bridge.offers.lock().unwrap()["project-data"].clone();
    reply(
        &offer,
        &json!({"id":1, "method":"tools/call", "params":{"name":name,"arguments":args}}),
    )
    .await
    .unwrap()
}

fn project_data(reply: Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn capability<'a>(
    report: &'a wisp_dto::AcpBridgeCapabilities,
    name: &str,
) -> &'a wisp_dto::AcpBridgeCapability {
    report
        .capabilities
        .iter()
        .find(|capability| capability.name == name)
        .unwrap()
}

async fn capability_report(bridge: &Bridge) -> wisp_dto::AcpBridgeCapabilities {
    serde_json::from_value(project_data(
        project_query(bridge, crate::acp_capabilities::NAME, json!({})).await,
    ))
    .unwrap()
}

#[tokio::test]
async fn bridge_capabilities_match_the_offer_and_refresh_on_the_next_prompt() {
    let (server, bridge, out, calls, _, temp) = delegation_fixture(false).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let report = capability_report(&bridge).await;
    assert_eq!(report.schema_version, 1);
    assert_eq!(report.project_id, crate::PROJECT);
    assert_eq!(report.frame_id, out.frame);
    assert_eq!(report.turn_id.as_deref(), Some("delegating-turn"));
    assert_eq!(report.actor, "acp_agent");
    assert_eq!(report.scope, "active_project");
    assert_eq!(report.exploration_id, None);
    let offer = bridge.offers.lock().unwrap()["project-data"].clone();
    let listed = reply(&offer, &json!({"id":1,"method":"tools/list"}))
        .await
        .unwrap();
    let initialized = reply(&offer, &json!({"id":2,"method":"initialize"}))
        .await
        .unwrap();
    assert!(initialized["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains(crate::acp_capabilities::NAME));
    for tool in &report.tool_access {
        assert!(listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == tool.name));
    }
    assert_eq!(report.tool_access.len(), offer.tools.len());
    assert_eq!(report.hidden_tools.offered, offer.hidden.len());
    assert_eq!(
        report.hidden_tools.offered,
        report.hidden_tools.available
            + report.hidden_tools.approval_required
            + report.hidden_tools.blocked
    );
    for name in [
        "skills.read",
        "memory.read",
        "artifacts.read",
        "research_graph.read",
        "execution_contexts.read",
        "delegation.inline",
        "workflows.selected",
        "delegation.results",
        "questions.ask",
        "references.resource_links",
    ] {
        assert!(capability(&report, name).allowed, "{name}: {report:?}");
    }
    for name in [
        "media.image",
        "media.video",
        "browser.external",
        "mcp_apps.render",
        "documents.browser_render",
        "harness.write",
    ] {
        assert!(!capability(&report, name).allowed, "{name}");
        assert!(capability(&report, name).reason.is_some());
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    server
        .0
        .store
        .set_setting(crate::runtime::MEMORY_ENABLED, "false")
        .await
        .unwrap();
    assert!(
        capability(&capability_report(&bridge).await, "memory.read").allowed,
        "the offer is stable for this prompt"
    );
    drop(lease);
    assert_eq!(
        project_query(&bridge, crate::acp_capabilities::NAME, json!({})).await["result"]["isError"],
        true
    );
    let next = server
        .bridge_offer(crate::PROJECT, temp.path().to_str().unwrap(), &out.frame)
        .await
        .unwrap();
    bridge.offer("project-data", temp.path(), next.tools, next.hidden);
    let lease = bridge
        .activate(
            "project-data",
            output(&server, &out.frame, "next-prompt"),
            false,
        )
        .unwrap();
    let next = capability_report(&bridge).await;
    assert!(!capability(&next, "memory.read").allowed);
    assert_eq!(next.turn_id.as_deref(), Some("next-prompt"));
    drop(lease);
    server.shutdown().await;
}

struct CapabilityProbe {
    name: &'static str,
    read_only: bool,
    minimum: Approval,
    ran: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl Tool for CapabilityProbe {
    fn name(&self) -> &str {
        self.name
    }
    fn read_only(&self) -> bool {
        self.read_only
    }
    fn minimum_approval(&self) -> Approval {
        self.minimum
    }
    fn schema(&self) -> wisp_llm::ToolSchema {
        wisp_llm::ToolSchema::new(
            self.name,
            "private-configuration-must-not-appear",
            json!({"type":"object"}),
        )
    }
    async fn run(&self, _: &Value, _: &dyn ToolEnv) -> ToolResult {
        self.ran.fetch_add(1, Ordering::Relaxed);
        ToolResult::ok("called")
    }
}

#[tokio::test]
async fn bridge_capabilities_use_dispatch_gates_without_executing_or_approving_tools() {
    use wisp_dto::AcpBridgeToolStatus as Status;
    let (server, bridge, out, _, _, temp) = delegation_fixture(false).await;
    let ran = Arc::new(AtomicUsize::new(0));
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(CapabilityProbe {
            name: "generate_image",
            read_only: false,
            minimum: Approval::Ask,
            ran: ran.clone(),
        }),
        Box::new(CapabilityProbe {
            name: "wisp_list_artifacts",
            read_only: true,
            minimum: Approval::Allow,
            ran: ran.clone(),
        }),
    ];
    let hidden: Vec<Box<dyn Tool>> = vec![Box::new(CapabilityProbe {
        name: "hidden_service_write",
        read_only: false,
        minimum: Approval::Ask,
        ran: ran.clone(),
    })];
    let report =
        crate::acp_capabilities::tool(&server, crate::PROJECT, &out.frame, &tools, &hidden);
    tools.push(report);
    bridge.offer("project-data", temp.path(), tools, hidden);
    for (restriction, expected) in [
        ("normal", Status::ApprovalRequired),
        ("full", Status::Available),
        ("deny", Status::Blocked),
        ("plan", Status::Blocked),
        ("freeze", Status::Blocked),
        ("unattended", Status::ApprovalRequired),
    ] {
        let mut policy = out.as_ref().clone();
        policy.full_access = restriction != "normal";
        match restriction {
            "deny" => {
                for name in ["generate_image", "hidden_service_write"] {
                    policy
                        .approvals
                        .rules
                        .insert(name.into(), crate::approvals::ToolRule::Deny);
                }
            }
            "plan" => policy.plan_mode = true,
            "freeze" => policy.write_locked = true,
            "unattended" => {
                policy.lab_mail = true;
                // This read-only report itself is preapproved. Reporting target
                // gates must not consume permission or create their prompts.
                policy.always.insert(crate::acp_capabilities::NAME.into());
            }
            _ => {}
        }
        let lease = bridge
            .activate("project-data", Arc::new(policy), false)
            .unwrap();
        let report = capability_report(&bridge).await;
        let image = report
            .tool_access
            .iter()
            .find(|tool| tool.name == "generate_image")
            .unwrap();
        assert_eq!(image.status, expected, "{restriction}: {report:?}");
        assert_eq!(
            capability(&report, "media.image").allowed,
            expected != Status::Blocked
        );
        assert_eq!(
            capability(&report, "scientific_mcp").allowed,
            expected != Status::Blocked
        );
        let raw = serde_json::to_string(&report).unwrap();
        assert!(!raw.contains("private-configuration-must-not-appear"));
        assert!(
            !raw.contains("hidden_service_write"),
            "hidden schemas stay behind search"
        );
        assert!(out.session.live.lock().unwrap().approvals.is_empty());
        if expected == Status::Blocked {
            let denied = project_query(&bridge, "generate_image", json!({})).await;
            assert_eq!(denied["result"]["isError"], true);
            assert_eq!(
                denied["result"]["content"][0]["text"].as_str(),
                image.reason.as_deref()
            );
        }
        assert_eq!(ran.load(Ordering::Relaxed), 0);
        drop(lease);
    }
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_capabilities_reject_foreign_context_unknown_arguments_and_denied_queries() {
    let (server, bridge, out, _, _, _temp) = delegation_fixture(false).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    assert_eq!(
        project_query(
            &bridge,
            crate::acp_capabilities::NAME,
            json!({"project_id":"other"})
        )
        .await["result"]["isError"],
        true
    );
    drop(lease);
    let other = server.create_conversation(crate::PROJECT).await.unwrap();
    let lease = bridge
        .activate(
            "project-data",
            output(&server, &other, "wrong-context"),
            false,
        )
        .unwrap();
    assert_eq!(
        project_query(&bridge, crate::acp_capabilities::NAME, json!({})).await["result"]["isError"],
        true
    );
    drop(lease);
    let mut policy = out.as_ref().clone();
    policy.full_access = true;
    policy.approvals.rules.insert(
        crate::acp_capabilities::NAME.into(),
        crate::approvals::ToolRule::Deny,
    );
    let lease = bridge
        .activate("project-data", Arc::new(policy), false)
        .unwrap();
    assert_eq!(
        project_query(&bridge, crate::acp_capabilities::NAME, json!({})).await["result"]["isError"],
        true
    );
    drop(lease);
    let missing = "missing-report-frame";
    bridge.offer(
        "project-data",
        _temp.path(),
        vec![crate::acp_capabilities::tool(
            &server,
            crate::PROJECT,
            missing,
            &[],
            &[],
        )],
        vec![],
    );
    let lease = bridge
        .activate(
            "project-data",
            output(&server, missing, "missing-frame"),
            false,
        )
        .unwrap();
    let result = project_query(&bridge, crate::acp_capabilities::NAME, json!({})).await;
    assert_eq!(result["result"]["isError"], true);
    assert!(result.to_string().contains("conversation no longer exists"));
    drop(lease);
    server.shutdown().await;
}

struct DelegatedModel {
    calls: Arc<AtomicUsize>,
    gate: Arc<tokio::sync::Semaphore>,
}

async fn execution_context_report(bridge: &Bridge) -> wisp_dto::AcpExecutionContexts {
    serde_json::from_value(project_data(
        project_query(bridge, "wisp_list_execution_contexts", json!({})).await,
    ))
    .unwrap()
}

async fn saved_contexts(server: &crate::Server) -> wisp_store::ExecutionContext {
    let mut selected = wisp_store::ExecutionContext::new("ssh:selected", "Selected GPU").unwrap();
    selected.config_json = json!({"hostname":"private.example.invalid", "username":"private-user", "key_path":"private-key-path", "legacy_token":"secret-not-in-report"}).to_string();
    selected.capabilities_json = json!({"os":"Linux", "cpu_count":32, "gpu_summary":"1 GPU", "scheduler":"slurm", "python_version":"3.12"}).to_string();
    selected.last_probe_at = Some(42);
    selected.last_probe_status = Some("ok".into());
    server
        .0
        .store
        .upsert_execution_context(&selected)
        .await
        .unwrap();
    for (id, label) in [
        ("ssh:unselected", "Unselected host"),
        ("wsl:OfflineTest", "Offline WSL"),
    ] {
        server
            .0
            .store
            .upsert_execution_context(&wisp_store::ExecutionContext::new(id, label).unwrap())
            .await
            .unwrap();
    }
    selected
}

#[tokio::test]
async fn bridge_execution_contexts_read_live_metadata_without_configuration_or_side_effects() {
    let (server, bridge, out, calls, _, _temp) = delegation_fixture(false).await;
    let mut selected = saved_contexts(&server).await;
    server
        .0
        .store
        .set_session_execution_context_enabled(&out.frame, &selected.id, true)
        .await
        .unwrap();
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let report = execution_context_report(&bridge).await;
    assert_eq!(report.project_id, crate::PROJECT);
    assert_eq!(report.frame_id, out.frame);
    assert!(!report.restricted);
    assert_eq!(report.contexts.len(), 4);
    let gpu = report
        .contexts
        .iter()
        .find(|context| context.id == selected.id)
        .unwrap();
    assert_eq!(gpu.label, "Selected GPU");
    assert_eq!(gpu.capabilities["cpu_count"], 32);
    assert_eq!(gpu.last_probe_at, Some(42));
    assert_eq!(gpu.last_probe_status.as_deref(), Some("ok"));
    assert!(gpu.selected && gpu.supported_on_host);
    assert!(
        report
            .contexts
            .iter()
            .find(|context| context.id == "local")
            .unwrap()
            .selected
    );
    assert!(
        !report
            .contexts
            .iter()
            .find(|context| context.id == "ssh:unselected")
            .unwrap()
            .selected
    );
    assert_eq!(
        report
            .contexts
            .iter()
            .find(|context| context.kind == "wsl")
            .unwrap()
            .supported_on_host,
        cfg!(windows)
    );
    let raw = serde_json::to_string(&report).unwrap();
    for secret in [
        "config_json",
        "configJson",
        "private.example.invalid",
        "private-user",
        "private-key-path",
        "secret-not-in-report",
    ] {
        assert!(!raw.contains(secret), "{secret}: {raw}");
    }
    assert_eq!(
        server
            .0
            .store
            .get_execution_context(&selected.id)
            .await
            .unwrap()
            .unwrap(),
        selected
    );
    assert_eq!(
        server
            .0
            .store
            .list_session_execution_context_ids(&out.frame)
            .await
            .unwrap(),
        vec![selected.id.clone()]
    );
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        project_query(
            &bridge,
            "wisp_list_execution_contexts",
            json!({"frame_id":"other"})
        )
        .await["result"]["isError"],
        true
    );
    // Stored probe and selection updates are reflected without renewing the
    // offer. Reading does not connect or rerun the probe that last failed.
    selected.last_probe_at = Some(43);
    selected.last_probe_status = Some("error".into());
    selected.last_probe_error = Some("Offline timeout".into());
    server
        .0
        .store
        .upsert_execution_context(&selected)
        .await
        .unwrap();
    server
        .0
        .store
        .set_session_execution_context_enabled(&out.frame, &selected.id, false)
        .await
        .unwrap();
    let report = execution_context_report(&bridge).await;
    let gpu = report
        .contexts
        .iter()
        .find(|context| context.id == selected.id)
        .unwrap();
    assert!(!gpu.selected);
    assert_eq!(gpu.last_probe_at, Some(43));
    assert_eq!(gpu.last_probe_error.as_deref(), Some("Offline timeout"));
    drop(lease);
    for restriction in ["plan", "freeze", "deny"] {
        let mut policy = out.as_ref().clone();
        policy.full_access = true;
        match restriction {
            "plan" => policy.plan_mode = true,
            "freeze" => policy.write_locked = true,
            _ => {
                policy.approvals.rules.insert(
                    "wisp_list_execution_contexts".into(),
                    crate::approvals::ToolRule::Deny,
                );
            }
        }
        let lease = bridge
            .activate("project-data", Arc::new(policy), false)
            .unwrap();
        assert_eq!(
            project_query(&bridge, "wisp_list_execution_contexts", json!({})).await["result"]
                ["isError"],
            restriction == "deny"
        );
        assert_eq!(
            capability(&capability_report(&bridge).await, "execution_contexts.read").allowed,
            restriction != "deny"
        );
        drop(lease);
    }
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    selected.capabilities_json = "malformed probe metadata".into();
    server
        .0
        .store
        .upsert_execution_context(&selected)
        .await
        .unwrap();
    let invalid = project_query(&bridge, "wisp_list_execution_contexts", json!({})).await;
    assert_eq!(invalid["result"]["isError"], true);
    assert!(invalid
        .to_string()
        .contains("Invalid saved probe capabilities"));
    drop(lease);
    assert_eq!(
        project_query(&bridge, "wisp_list_execution_contexts", json!({})).await["result"]
            ["isError"],
        true
    );
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_execution_contexts_restrict_children_and_explorations_to_their_own_selection() {
    let (server, bridge, out, calls, _, temp) = delegation_fixture(false).await;
    let selected = saved_contexts(&server).await;
    let child = server.create_conversation(crate::PROJECT).await.unwrap();
    server
        .0
        .store
        .set_session_dispatched_from(&child, &out.frame)
        .await
        .unwrap();
    server
        .0
        .store
        .set_session_execution_context_enabled(&out.frame, "ssh:unselected", true)
        .await
        .unwrap();
    out.session.live.lock().unwrap().running = false;
    server
        .0
        .store
        .append_message(
            &out.frame,
            1,
            &wisp_llm::Message::user("Compare execution contexts"),
        )
        .await
        .unwrap();
    server
        .0
        .store
        .append_message(
            &out.frame,
            2,
            &wisp_llm::Message::assistant("Saved checkpoint"),
        )
        .await
        .unwrap();
    let exploration = server
        .start_exploration(crate::PROJECT, &out.frame, None, "Context scope")
        .await
        .unwrap();
    for frame in [child.as_str(), exploration.session.as_str()] {
        // Exploration setup may inherit the parent's selections; replace that
        // explicit fixture grant before checking the branch's own scope.
        server
            .0
            .store
            .set_session_execution_context_enabled(frame, "ssh:unselected", false)
            .await
            .unwrap();
        server
            .0
            .store
            .set_session_execution_context_enabled(frame, &selected.id, true)
            .await
            .unwrap();
        let offered = server
            .bridge_offer(crate::PROJECT, temp.path().to_str().unwrap(), frame)
            .await
            .unwrap();
        bridge.offer("project-data", temp.path(), offered.tools, offered.hidden);
        let lease = bridge
            .activate(
                "project-data",
                output(&server, frame, "context-list"),
                false,
            )
            .unwrap();
        let report = execution_context_report(&bridge).await;
        assert!(report.restricted);
        assert_eq!(report.contexts.len(), 2);
        assert!(report
            .contexts
            .iter()
            .all(|context| context.id == "local" || context.id == selected.id));
        assert!(report.contexts.iter().all(|context| context.selected));
        server
            .0
            .store
            .set_session_execution_context_enabled(frame, &selected.id, false)
            .await
            .unwrap();
        let revoked = execution_context_report(&bridge).await;
        assert_eq!(revoked.contexts.len(), 1);
        assert_eq!(revoked.contexts[0].id, "local");
        drop(lease);
        let wrong = bridge
            .activate(
                "project-data",
                output(&server, &out.frame, "wrong-context"),
                false,
            )
            .unwrap();
        assert_eq!(
            project_query(&bridge, "wisp_list_execution_contexts", json!({})).await["result"]
                ["isError"],
            true
        );
        drop(wrong);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    server.shutdown().await;
}

#[async_trait::async_trait]
impl wisp_llm::Provider for DelegatedModel {
    fn name(&self) -> &str {
        "offline"
    }
    fn model(&self) -> &str {
        "offline"
    }
    async fn complete(
        &self,
        _: &[wisp_llm::Message],
        _: &[wisp_llm::ToolSchema],
    ) -> wisp_llm::Result<wisp_llm::Completion> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let _permit = self.gate.acquire().await.unwrap();
        Ok(wisp_llm::Completion {
            content: r#"{"summary":"Offline delegated result"}"#.into(),
            finish_reason: Some("stop".into()),
            ..Default::default()
        })
    }
    async fn stream(
        &self,
        messages: &[wisp_llm::Message],
        tools: &[wisp_llm::ToolSchema],
        sink: &mut dyn wisp_llm::StreamSink,
    ) -> wisp_llm::Result<wisp_llm::Completion> {
        let result = self.complete(messages, tools).await?;
        sink.on_text(&result.content);
        Ok(result)
    }
}

async fn delegation_fixture(
    wait: bool,
) -> (
    crate::Server,
    Arc<Bridge>,
    Arc<ServerOutput>,
    Arc<AtomicUsize>,
    Arc<tokio::sync::Semaphore>,
    tempfile::TempDir,
) {
    let temp = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(usize::from(!wait)));
    let factory: crate::ModelFactory = {
        let calls = calls.clone();
        let gate = gate.clone();
        Arc::new(move |_| {
            Box::new(DelegatedModel {
                calls: calls.clone(),
                gate: gate.clone(),
            })
        })
    };
    let server = crate::Server::open_with_models(crate::tests::config(temp.path()), factory)
        .await
        .unwrap();
    let frame = server.create_conversation(crate::PROJECT).await.unwrap();
    let out = output(&server, &frame, "delegating-turn");
    let offered = server
        .bridge_offer(crate::PROJECT, temp.path().to_str().unwrap(), &frame)
        .await
        .unwrap();
    let bridge = offered.bridge;
    bridge.offer("project-data", temp.path(), offered.tools, offered.hidden);
    (server, bridge, out, calls, gate, temp)
}

fn delegation_args(background: bool, capability: &str) -> Value {
    json!({"goal":"Offline batch", "background":background, "tasks":[
        {"id":"first", "instruction":"Summarize the supplied data", "capabilities":[capability]},
        {"id":"second", "instruction":"Review the first result", "capabilities":["reasoning"], "depends_on":["first"]}
    ]})
}

async fn pending_question(server: &crate::Server, out: &ServerOutput) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let rows = server
                .0
                .store
                .pending_ask_user_requests(&out.frame)
                .await
                .unwrap();
            if let Some((request, _)) = rows.into_iter().find(|(request, _)| {
                out.session
                    .live
                    .lock()
                    .unwrap()
                    .questions
                    .contains_key(request)
            }) {
                return request;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn question_snapshot(server: &crate::Server, frame: &str) -> crate::dto::Snapshot {
    let request = serde_json::from_value(json!({"session_id":frame})).unwrap();
    serde_json::from_value(server.snapshot(crate::PROJECT, &request).await.unwrap()).unwrap()
}

fn start_question(bridge: &Arc<Bridge>, args: Value) -> tokio::task::JoinHandle<Value> {
    let bridge = bridge.clone();
    tokio::spawn(async move { project_query(&bridge, "ask_user", args).await })
}

#[tokio::test]
async fn bridge_questions_resolve_the_same_call_with_validated_answers() {
    let (server, bridge, out, calls, _, _temp) = delegation_fixture(false).await;
    let mut policy = out.as_ref().clone();
    policy.full_access = true;
    policy.plan_mode = true;
    policy.write_locked = true;
    let lease = bridge
        .activate("project-data", Arc::new(policy), false)
        .unwrap();
    for (freeform, answer) in [(false, " GRCh38 "), (true, " a different reference ")] {
        let task = start_question(
            &bridge,
            json!({"question":"Which reference?", "options":[{"label":"GRCh38"}], "allow_freeform":freeform}),
        );
        let request = pending_question(&server, &out).await;
        let snapshot = question_snapshot(&server, &out.frame).await;
        assert!(snapshot.running);
        assert!(
            snapshot.approvals.is_empty(),
            "questions are not approval grants"
        );
        let row = snapshot
            .items
            .iter()
            .find(|row| row.call_id.as_deref() == Some(&request))
            .unwrap();
        let card =
            wisp_dto::parse_question_card(&serde_json::from_str::<Value>(&row.text).unwrap());
        assert_eq!(card.source, wisp_dto::PlanSource::Acp);
        assert_eq!(card.state, wisp_dto::QuestionState::Pending);
        assert_eq!(card.request_id.as_deref(), Some(request.as_str()));
        assert!(
            !task.is_finished(),
            "Full access must not answer the question"
        );
        for invalid in ["", " "] {
            assert!(server
                .answer_acp_question(crate::PROJECT, &out.frame, &request, invalid)
                .await
                .is_err());
        }
        if !freeform {
            assert!(server
                .answer_acp_question(crate::PROJECT, &out.frame, &request, "T2T")
                .await
                .is_err());
        }
        let other = server.create_conversation(crate::PROJECT).await.unwrap();
        assert!(server
            .answer_acp_question(crate::PROJECT, &other, &request, answer)
            .await
            .is_err());
        assert!(server
            .answer_acp_question("foreign-project", &out.frame, &request, answer)
            .await
            .is_err());
        assert!(server
            .answer_acp_question(crate::PROJECT, &out.frame, "unknown", answer)
            .await
            .is_err());
        server
            .answer_acp_question(crate::PROJECT, &out.frame, &request, answer)
            .await
            .unwrap();
        assert!(server
            .answer_acp_question(crate::PROJECT, &out.frame, &request, answer)
            .await
            .is_err());
        let reply = tokio::time::timeout(std::time::Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(reply["result"]["content"][0]["text"], answer.trim());
        assert!(server
            .0
            .store
            .ask_user_rows_for_frame(&out.frame)
            .await
            .unwrap()
            .is_empty());
        assert!(out.session.live.lock().unwrap().questions.is_empty());
        assert_eq!(out.session.live.lock().unwrap().turn_id, "delegating-turn");
    }
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "an answer must not start a native turn"
    );
    drop(lease);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_questions_expire_on_stop_lease_end_and_replacement() {
    let (server, bridge, out, _, _, _temp) = delegation_fixture(false).await;
    for (index, mode) in ["stop", "lease", "replacement"].into_iter().enumerate() {
        let turn = format!("question-turn-{index}");
        let out = output(&server, &out.frame, &turn);
        let lease = bridge.activate("project-data", out.clone(), false).unwrap();
        let task = start_question(&bridge, json!({"question":"Continue?"}));
        let request = pending_question(&server, &out).await;
        let replacement = match mode {
            "stop" => {
                assert!(out.session.stop_turn(&turn));
                None
            }
            "replacement" => Some(
                bridge
                    .activate(
                        "project-data",
                        output(&server, &out.frame, "replacement-turn"),
                        false,
                    )
                    .unwrap(),
            ),
            _ => None,
        };
        drop(lease);
        assert!(!out
            .session
            .live
            .lock()
            .unwrap()
            .questions
            .contains_key(&request));
        assert!(server
            .answer_acp_question(crate::PROJECT, &out.frame, &request, "late")
            .await
            .is_err());
        let reply = tokio::time::timeout(std::time::Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply["result"]["isError"], true);
        let rows = server
            .0
            .store
            .ask_user_rows_for_frame(&out.frame)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().find(|row| row.0 == request).unwrap().2,
            "expired"
        );
        let snapshot = question_snapshot(&server, &out.frame).await;
        assert_eq!(
            snapshot
                .items
                .iter()
                .find(|row| row.call_id.as_deref() == Some(&request))
                .unwrap()
                .status
                .as_deref(),
            Some("expired")
        );
        if let Some(replacement) = replacement {
            let task = start_question(&bridge, json!({"question":"New question?"}));
            let fresh = pending_question(&server, &out).await;
            out.session.cancel_questions(&turn); // late old-turn cleanup cannot revoke the new card
            server
                .answer_acp_question(crate::PROJECT, &out.frame, &fresh, "yes")
                .await
                .unwrap();
            let reply = tokio::time::timeout(std::time::Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply["result"]["isError"], false);
            drop(replacement);
        }
    }
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_questions_cleanup_survives_a_disconnected_caller() {
    let (server, bridge, out, _, _, _temp) = delegation_fixture(false).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let task = start_question(&bridge, json!({"question":"Continue?"}));
    let request = pending_question(&server, &out).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(lease);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let rows = server
                .0
                .store
                .ask_user_rows_for_frame(&out.frame)
                .await
                .unwrap();
            if rows
                .iter()
                .any(|row| row.0 == request && row.2 == "expired")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(out.session.live.lock().unwrap().questions.is_empty());
    assert!(server
        .answer_acp_question(crate::PROJECT, &out.frame, &request, "late")
        .await
        .is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_questions_restore_as_expired_and_reject_invalid_or_denied_calls() {
    let (server, bridge, out, _, _, _temp) = delegation_fixture(false).await;
    let payload = json!({"question":"A long question", "options":[{"label":"x".repeat(100_000)}]});
    server
        .0
        .store
        .insert_ask_user_request("orphan", &out.frame, &payload.to_string())
        .await
        .unwrap();
    let snapshot = question_snapshot(&server, &out.frame).await;
    let row = snapshot
        .items
        .iter()
        .find(|row| row.call_id.as_deref() == Some("orphan"))
        .unwrap();
    let card = wisp_dto::parse_question_card(&serde_json::from_str::<Value>(&row.text).unwrap());
    assert_eq!(card.state, wisp_dto::QuestionState::Expired);
    assert_eq!(
        card.options[0].label.len(),
        100_000,
        "structured JSON must not be cut"
    );
    assert!(server
        .answer_acp_question(crate::PROJECT, &out.frame, "orphan", "late")
        .await
        .is_err());
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    for args in [
        json!({}),
        json!({"question":"?", "allow_freeform":false}),
        json!({"question":"?", "options":[{}]}),
    ] {
        assert_eq!(
            project_query(&bridge, "ask_user", args).await["result"]["isError"],
            true
        );
    }
    drop(lease);
    let mut policy = out.as_ref().clone();
    policy.full_access = true;
    policy
        .approvals
        .rules
        .insert("ask_user".into(), crate::approvals::ToolRule::Deny);
    let lease = bridge
        .activate("project-data", Arc::new(policy), false)
        .unwrap();
    assert!(!capability(&capability_report(&bridge).await, "questions.ask").allowed);
    assert_eq!(
        project_query(&bridge, "ask_user", json!({"question":"?"})).await["result"]["isError"],
        true
    );
    assert_eq!(
        server
            .0
            .store
            .ask_user_rows_for_frame(&out.frame)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(out.session.live.lock().unwrap().questions.is_empty());
    drop(lease);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_delegation_runs_and_reads_only_its_conversations_results() {
    let (server, bridge, out, calls, _, temp) = delegation_fixture(false).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let result = project_data(
        project_query(
            &bridge,
            crate::delegation::DELEGATE,
            delegation_args(false, "reasoning"),
        )
        .await,
    );
    let batches = server
        .delegated_batches(crate::PROJECT, &out.frame)
        .await
        .unwrap();
    assert_eq!(batches.len(), 1, "{result}");
    let batch = &batches[0];
    assert_eq!(batch.status, "succeeded", "{result}");
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(batch.tasks.iter().all(|task| task.status == "succeeded"));
    let args = json!({"workflow_id":batch.id, "task_id":"first"});
    let full = project_data(project_query(&bridge, crate::delegation::RESULT, args.clone()).await);
    assert_eq!(
        full["response"]["output"]["summary"],
        "Offline delegated result"
    );

    let other = server.create_conversation(crate::PROJECT).await.unwrap();
    let other_out = output(&server, &other, "other-turn");
    drop(lease);
    // A mismatched active context cannot use a prior conversation's tools.
    let lease = bridge
        .activate("project-data", other_out.clone(), false)
        .unwrap();
    assert_eq!(
        project_query(&bridge, crate::delegation::RESULT, args.clone()).await["result"]["isError"],
        true
    );
    assert_eq!(
        project_query(
            &bridge,
            crate::delegation::DELEGATE,
            delegation_args(false, "reasoning")
        )
        .await["result"]["isError"],
        true
    );
    drop(lease);
    let offered = server
        .bridge_offer(crate::PROJECT, temp.path().to_str().unwrap(), &other)
        .await
        .unwrap();
    bridge.offer("project-data", temp.path(), offered.tools, offered.hidden);
    let lease = bridge.activate("project-data", other_out, false).unwrap();
    let refused = project_query(&bridge, crate::delegation::RESULT, args).await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(refused.to_string().contains("does not belong"));
    drop(lease);
    // Sustained subagents do not gain a second delegation channel.
    server
        .0
        .store
        .set_session_dispatched_from(&other, &out.frame)
        .await
        .unwrap();
    let child = server
        .bridge_offer(crate::PROJECT, temp.path().to_str().unwrap(), &other)
        .await
        .unwrap();
    assert!(!child.tools.iter().any(|tool| [
        crate::delegation::DELEGATE,
        crate::workflows::RUN_SELECTED,
        crate::delegation::RESULT,
        wisp_tools::ask_user::ASK_USER
    ]
    .contains(&tool.name())));
    bridge.offer("project-data", temp.path(), child.tools, child.hidden);
    let lease = bridge
        .activate(
            "project-data",
            output(&server, &other, "child-report"),
            false,
        )
        .unwrap();
    let report = capability_report(&bridge).await;
    assert!(!capability(&report, "delegation.inline").allowed);
    assert!(!capability(&report, "workflows.selected").allowed);
    assert!(!capability(&report, "delegation.results").allowed);
    assert!(!capability(&report, "questions.ask").allowed);
    drop(lease);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_delegation_requires_a_native_worker_model() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = crate::tests::config(temp.path());
    config.model = None;
    let calls = Arc::new(AtomicUsize::new(0));
    let server =
        crate::Server::open_with_models(config, crate::tests::models(calls.clone(), false))
            .await
            .unwrap();
    let frame = server.create_conversation(crate::PROJECT).await.unwrap();
    let offered = server
        .bridge_offer(crate::PROJECT, temp.path().to_str().unwrap(), &frame)
        .await
        .unwrap();
    let bridge = offered.bridge;
    bridge.offer("project-data", temp.path(), offered.tools, offered.hidden);
    let lease = bridge
        .activate(
            "project-data",
            output(&server, &frame, "without-model"),
            false,
        )
        .unwrap();
    let result = project_query(
        &bridge,
        crate::delegation::DELEGATE,
        delegation_args(false, "reasoning"),
    )
    .await;
    assert_eq!(result["result"]["isError"], true);
    assert!(
        result
            .to_string()
            .contains("No eligible worker or conversation model"),
        "{result}"
    );
    let report = capability_report(&bridge).await;
    assert!(!capability(&report, "delegation.inline").allowed);
    assert!(capability(&report, "delegation.results").allowed);
    assert!(
        capability(&report, "workflows.selected").allowed,
        "saved ACP-only workflows do not require a native worker"
    );
    assert_eq!(
        report
            .tool_access
            .iter()
            .find(|tool| tool.name == crate::delegation::DELEGATE)
            .unwrap()
            .status,
        wisp_dto::AcpBridgeToolStatus::Unavailable,
    );
    assert!(server
        .delegated_batches(crate::PROJECT, &frame)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    drop(lease);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_selected_workflow_cancellation_cleans_up_its_single_plan_prompt() {
    let (server, bridge, out, calls, _, _temp) = delegation_fixture(false).await;
    let template = server
        .save_workflow(crate::workflows::Workflow {
            name: "Read selected data".into(),
            goal: "Read the data".into(),
            tasks: vec![crate::workflows::WorkflowTask {
                title: "Read".into(),
                instructions: "Summarize the supplied data".into(),
                capabilities: vec!["reasoning".into()],
                ..Default::default()
            }],
            ..Default::default()
        })
        .await
        .unwrap()
        .pop()
        .unwrap();
    let request = crate::dto::SendRequest {
        session_id: out.frame.clone(),
        request_id: out.turn.clone(),
        message: "Use this workflow".into(),
        resume: false,
        resume_after: None,
        attachments: vec![],
        references: vec![wisp_dto::ComposerReferenceArg::Workflow {
            id: template.id.clone(),
        }],
        acp_agent_id: None,
    };
    server
        .0
        .store
        .accept_server_turn(
            &out.frame,
            &out.turn,
            &serde_json::to_string(&request).unwrap(),
        )
        .await
        .unwrap();
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let task = {
        let bridge = bridge.clone();
        tokio::spawn(async move {
            project_query(
                &bridge,
                crate::workflows::RUN_SELECTED,
                json!({"workflow_id": template.id, "revision": template.revision()}),
            )
            .await
        })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    let batches = server
        .delegated_batches(crate::PROJECT, &out.frame)
        .await
        .unwrap();
    assert_eq!(
        batches.len(),
        1,
        "the only prompt is the prepared plan, not generic tool approval"
    );
    assert_eq!(out.session.live.lock().unwrap().approvals.len(), 1);
    drop(lease);
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(project_data(reply)["status"], "denied");
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    assert!(server
        .delegated_batches(crate::PROJECT, &out.frame)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_delegation_cancels_pending_approval_without_leaving_a_draft() {
    let (server, bridge, out, calls, _, _temp) = delegation_fixture(false).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let task = {
        let bridge = bridge.clone();
        tokio::spawn(async move {
            project_query(
                &bridge,
                crate::delegation::DELEGATE,
                delegation_args(false, "code_run"),
            )
            .await
        })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    assert_eq!(
        server
            .delegated_batches(crate::PROJECT, &out.frame)
            .await
            .unwrap()
            .len(),
        1
    );
    // Ending a prompt does not set the reusable session's Stop flag.
    drop(lease);
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(project_data(reply)["status"], "denied");
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    assert!(server
        .delegated_batches(crate::PROJECT, &out.frame)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_delegation_finishes_cancellation_after_the_caller_disconnects() {
    let (server, bridge, out, calls, _, _temp) = delegation_fixture(true).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let task = {
        let bridge = bridge.clone();
        tokio::spawn(async move {
            project_query(
                &bridge,
                crate::delegation::DELEGATE,
                delegation_args(false, "reasoning"),
            )
            .await
        })
    };
    wait_for(|| calls.load(Ordering::Relaxed) > 0).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(lease);
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let batches = server
                .delegated_batches(crate::PROJECT, &out.frame)
                .await
                .unwrap();
            if batches[0].status == "cancelled" {
                assert!(batches[0]
                    .tasks
                    .iter()
                    .all(|task| task.status == "cancelled"));
                let child = batches[0].tasks[0].conversation.as_ref().unwrap();
                assert!(!server.session(child).live.lock().unwrap().running);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "the dependent task must never start"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_delegation_background_batch_survives_its_parent_turn() {
    let (server, bridge, out, calls, gate, _temp) = delegation_fixture(true).await;
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    let handle = project_data(
        project_query(
            &bridge,
            crate::delegation::DELEGATE,
            delegation_args(true, "reasoning"),
        )
        .await,
    );
    assert_eq!(handle["completion_policy"], "background");
    wait_for(|| calls.load(Ordering::Relaxed) > 0).await;
    drop(lease);
    // An explicit background batch belongs to its card, not to the prompt lease.
    gate.add_permits(1);
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let batches = server
                .delegated_batches(crate::PROJECT, &out.frame)
                .await
                .unwrap();
            if batches[0].status == "succeeded" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_project_queries_read_only_the_bound_project_and_keep_policy_and_turn_gates() {
    use wisp_store::{ResearchEdge, ResearchNode, ResearchNodeKind};
    let (server, bridge, _, _, _temp) = fixture(false).await;
    let frame = server.create_conversation(crate::PROJECT).await.unwrap();
    let store = &server.0.store;
    store
        .create_project("private", "Other project", "private-root")
        .await
        .unwrap();
    store
        .create_frame("private-frame", "private", "OPERON", "offline")
        .await
        .unwrap();
    for (id, project, session, name) in [
        ("alpha", crate::PROJECT, frame.as_str(), "Alpha.csv"),
        ("beta", crate::PROJECT, frame.as_str(), "Beta.csv"),
        (
            "secret",
            "private",
            "private-frame",
            "Other-project-secret.csv",
        ),
    ] {
        store
            .save_artifact(id, project, session, name, "text/csv", name)
            .await
            .unwrap();
    }
    for (id, project) in [
        ("decision", crate::PROJECT),
        ("data", crate::PROJECT),
        ("private-node", "private"),
    ] {
        store
            .save_research_node(
                &ResearchNode::new(id, project, ResearchNodeKind::Decision, id).unwrap(),
            )
            .await
            .unwrap();
    }
    store
        .save_research_edge(
            &ResearchEdge::new("link", crate::PROJECT, "decision", "data", "uses").unwrap(),
        )
        .await
        .unwrap();
    let offered = server
        .bridge_offer(
            crate::PROJECT,
            server.0.config.workspace.to_str().unwrap(),
            &frame,
        )
        .await
        .unwrap();
    bridge.offer(
        "project-data",
        &server.0.config.workspace,
        offered.tools,
        offered.hidden,
    );
    let offer = bridge.offers.lock().unwrap()["project-data"].clone();
    let list = reply(&offer, &json!({"id":1,"method":"tools/list"}))
        .await
        .unwrap();
    for name in [
        "wisp_list_artifacts",
        "wisp_get_research_graph",
        "wisp_list_execution_contexts",
    ] {
        assert!(list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == name));
        assert_eq!(
            project_query(&bridge, name, json!({})).await["result"]["isError"],
            true
        );
    }
    let out = output(&server, &frame, "query-turn");
    let mut read_only = out.as_ref().clone();
    read_only.plan_mode = true;
    read_only.write_locked = true;
    let lease = bridge
        .activate("project-data", Arc::new(read_only), false)
        .unwrap();
    let artifacts = project_data(project_query(&bridge, "wisp_list_artifacts", json!({})).await);
    assert_eq!(artifacts["projectId"], crate::PROJECT);
    assert_eq!(artifacts["artifacts"].as_array().unwrap().len(), 2);
    assert!(!artifacts.to_string().contains("secret"));
    let filtered = project_data(
        project_query(
            &bridge,
            "wisp_list_artifacts",
            json!({"query":"ALPHA","limit":1}),
        )
        .await,
    );
    assert_eq!(filtered["artifacts"][0]["id"], "alpha");
    assert_eq!(filtered["artifacts"][0]["filename"], "Alpha.csv");
    let graph = project_data(project_query(&bridge, "wisp_get_research_graph", json!({})).await);
    assert!(graph.to_string().contains("decision"));
    assert!(graph["graph"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|edge| edge["id"] == "link"));
    assert!(!graph.to_string().contains("private-node"));
    for name in [
        "wisp_list_artifacts",
        "wisp_get_research_graph",
        "wisp_list_execution_contexts",
    ] {
        assert_eq!(
            project_query(&bridge, name, json!({"project_id":"private"})).await["result"]
                ["isError"],
            true
        );
    }
    assert_eq!(
        project_query(&bridge, "wisp_list_artifacts", json!({"limit":"all"})).await["result"]
            ["isError"],
        true
    );
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    drop(lease);
    let mut denied = out.as_ref().clone();
    denied.full_access = true;
    denied.approvals.rules.insert(
        "wisp_list_artifacts".into(),
        crate::approvals::ToolRule::Deny,
    );
    let lease = bridge
        .activate("project-data", Arc::new(denied), false)
        .unwrap();
    assert_eq!(
        project_query(&bridge, "wisp_list_artifacts", json!({})).await["result"]["isError"],
        true
    );
    drop(lease);
    let wrong = output(&server, "another-frame", "query-turn");
    let lease = bridge.activate("project-data", wrong, false).unwrap();
    assert_eq!(
        project_query(&bridge, "wisp_get_research_graph", json!({})).await["result"]["isError"],
        true
    );
    drop(lease);
    let lease = bridge.activate("project-data", out.clone(), false).unwrap();
    out.session.cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        project_query(&bridge, "wisp_get_research_graph", json!({})).await["result"]["isError"],
        true
    );
    drop(lease);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_project_queries_keep_exploration_baselines_and_siblings_isolated() {
    use wisp_store::{ResearchNode, ResearchNodeKind};
    let (server, bridge, _, _, _temp) = fixture(false).await;
    let main = server.create_conversation(crate::PROJECT).await.unwrap();
    let store = &server.0.store;
    store
        .append_message(&main, 1, &wisp_llm::Message::user("Compare approaches"))
        .await
        .unwrap();
    store
        .append_message(&main, 2, &wisp_llm::Message::assistant("Stable checkpoint"))
        .await
        .unwrap();
    let old_path = server.0.config.workspace.join("baseline-v1.csv");
    std::fs::write(&old_path, "baseline").unwrap();
    // Exploration baselines track version heads. A legacy artifact row with
    // no logical key is not a captured baseline; use the same versioned form
    // as files recorded by native turns.
    let version = |path: &std::path::Path| wisp_store::ArtifactVersionDraft {
        version_id: None,
        artifact_id: "baseline".into(),
        project_id: crate::PROJECT.into(),
        root_frame_id: main.clone(),
        filename: "Baseline.csv".into(),
        content_type: "text/csv".into(),
        storage_path: path.to_string_lossy().into_owned(),
        logical_key: Some("path:Baseline.csv".into()),
        size_bytes: None,
        checksum: None,
        producing_run_id: None,
        env_snapshot_hash: None,
        materialization: wisp_store::ArtifactMaterialization::Snapshot,
        capture_timing: wisp_store::ArtifactCaptureTiming::AtCreation,
    };
    store
        .save_artifact_version(&version(&old_path))
        .await
        .unwrap();
    store
        .save_research_node(
            &ResearchNode::new(
                "baseline-decision",
                crate::PROJECT,
                ResearchNodeKind::Decision,
                "Baseline decision",
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let first = server
        .start_exploration(crate::PROJECT, &main, None, "First")
        .await
        .unwrap();
    let second = server
        .start_exploration(crate::PROJECT, &main, None, "Second")
        .await
        .unwrap();
    // A separate mainline update must not change a candidate's artifact head.
    let new_path = server.0.config.workspace.join("baseline-v2.csv");
    std::fs::write(&new_path, "later mainline").unwrap();
    store
        .save_artifact_version(&version(&new_path))
        .await
        .unwrap();
    for (id, frame) in [
        ("late-mainline", main.as_str()),
        ("first-only", first.session.as_str()),
        ("second-only", second.session.as_str()),
    ] {
        store
            .save_artifact(
                id,
                crate::PROJECT,
                frame,
                &format!("{id}.csv"),
                "text/csv",
                &format!("{id}.csv"),
            )
            .await
            .unwrap();
        let scope = store.frame_state_scope(frame).await.unwrap().unwrap();
        store
            .save_research_node_in_scope(
                &ResearchNode::new(
                    format!("decision-{id}"),
                    crate::PROJECT,
                    ResearchNodeKind::Decision,
                    id,
                )
                .unwrap(),
                &scope,
            )
            .await
            .unwrap();
    }
    for (frame, own, absent, path) in [
        (
            main.as_str(),
            "late-mainline",
            ["first-only", "second-only"],
            &new_path,
        ),
        (
            first.session.as_str(),
            "first-only",
            ["late-mainline", "second-only"],
            &old_path,
        ),
        (
            second.session.as_str(),
            "second-only",
            ["late-mainline", "first-only"],
            &old_path,
        ),
    ] {
        let offered = server
            .bridge_offer(
                crate::PROJECT,
                server.0.config.workspace.to_str().unwrap(),
                frame,
            )
            .await
            .unwrap();
        bridge.offer(
            "project-data",
            &server.0.config.workspace,
            offered.tools,
            offered.hidden,
        );
        let lease = bridge
            .activate(
                "project-data",
                output(&server, frame, "scoped-query"),
                false,
            )
            .unwrap();
        let report = capability_report(&bridge).await;
        assert_eq!(report.exploration_id.is_some(), frame != main.as_str());
        if frame != main.as_str() {
            assert!(!capability(&report, "delegation.inline").allowed);
            assert!(!capability(&report, "workflows.selected").allowed);
        }
        let artifacts =
            project_data(project_query(&bridge, "wisp_list_artifacts", json!({})).await);
        let rows = artifacts["artifacts"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{artifacts}");
        assert!(rows.iter().any(|row| row["id"] == own));
        assert_eq!(
            rows.iter().find(|row| row["id"] == "baseline").unwrap()["storagePath"],
            path.to_str().unwrap()
        );
        let graph =
            project_data(project_query(&bridge, "wisp_get_research_graph", json!({})).await);
        assert!(graph.to_string().contains("baseline-decision"));
        assert!(graph.to_string().contains(&format!("decision-{own}")));
        for hidden in absent {
            assert!(!artifacts.to_string().contains(hidden), "{artifacts}");
            assert!(!graph.to_string().contains(hidden), "{graph}");
        }
        drop(lease);
    }
    // Missing frame metadata is an error, never an implicit mainline query.
    bridge.offer(
        "project-data",
        &server.0.config.workspace,
        wisp_app::project_context::tools(store, crate::PROJECT, "removed-frame"),
        vec![],
    );
    let lease = bridge
        .activate(
            "project-data",
            output(&server, "removed-frame", "query"),
            false,
        )
        .unwrap();
    assert_eq!(
        project_query(&bridge, "wisp_list_artifacts", json!({})).await["result"]["isError"],
        true
    );
    drop(lease);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_context_is_host_owned_emits_changes_and_expires_between_turns() {
    let (server, bridge, out, ran, temp) = fixture(false).await;
    assert_eq!(call(&bridge, json!({})).await["result"]["isError"], true);
    let lease = bridge.activate("test", out.clone(), false).unwrap();
    let result = call(
        &bridge,
        json!({"project_id":"other", "frame_id":"other", "turn_id":"other"}),
    )
    .await;
    assert_eq!(result["result"]["isError"], false, "{result}");
    let data: Value =
        serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(data["project"], crate::PROJECT);
    assert_eq!(data["frame"], "frame-a");
    assert_eq!(data["turn"], "turn-a");
    assert_eq!(data["root"], json!(temp.path()));
    assert_eq!(
        out.session.live.lock().unwrap().written,
        ["probe-result.txt"]
    );
    drop(lease);
    assert_eq!(call(&bridge, json!({})).await["result"]["isError"], true);
    let next = output(&server, "frame-a", "turn-b");
    let _lease = bridge.activate("test", next, false).unwrap();
    let result = call(&bridge, json!({})).await;
    assert!(result["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("turn-b"));
    assert_eq!(ran.load(Ordering::Relaxed), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn bridge_mutations_use_native_approval_and_deny_plan_and_freeze_gates() {
    let (server, bridge, out, ran, _temp) = fixture(true).await;
    let lease = bridge.activate("test", out.clone(), false).unwrap();
    let task = {
        let bridge = bridge.clone();
        tokio::spawn(async move { call(&bridge, json!({})).await })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    assert_eq!(ran.load(Ordering::Relaxed), 0);
    {
        let mut live = out.session.live.lock().unwrap();
        let id = live.approvals.keys().next().unwrap().clone();
        let (approval, reply) = live.approvals.remove(&id).unwrap();
        assert_eq!(approval.frame_id, "frame-a");
        assert_eq!(approval.tool, "bridge_probe");
        assert_eq!(approval.preview, "probe preview");
        reply.send(ConfirmDecision::Approved).unwrap();
    }
    assert_eq!(task.await.unwrap()["result"]["isError"], false);
    drop(lease);
    for restriction in ["deny", "plan", "freeze"] {
        let mut policy = out.as_ref().clone();
        policy.full_access = true;
        match restriction {
            "deny" => {
                policy
                    .approvals
                    .rules
                    .insert("bridge_probe".into(), crate::approvals::ToolRule::Deny);
            }
            "plan" => policy.plan_mode = true,
            _ => policy.write_locked = true,
        }
        let _lease = bridge.activate("test", Arc::new(policy), true).unwrap();
        assert_eq!(
            call(&bridge, json!({})).await["result"]["isError"],
            true,
            "{restriction}"
        );
    }
    assert_eq!(ran.load(Ordering::Relaxed), 1);
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    // A workflow's already approved, filtered tool list can execute without
    // asking a second time, while the hard gates above still take priority.
    let lease = bridge.activate("test", out.clone(), true).unwrap();
    assert_eq!(call(&bridge, json!({})).await["result"]["isError"], false);
    assert_eq!(ran.load(Ordering::Relaxed), 2);
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    drop(lease);
    let mut unattended = out.as_ref().clone();
    unattended.full_access = true;
    unattended.lab_mail = true;
    let _lease = bridge.activate("test", Arc::new(unattended), true).unwrap();
    let task = {
        let bridge = bridge.clone();
        tokio::spawn(async move { call(&bridge, json!({})).await })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    out.session.live.lock().unwrap().approvals.clear();
    assert_eq!(task.await.unwrap()["result"]["isError"], true);
    assert_eq!(ran.load(Ordering::Relaxed), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn session_permission_is_live_in_acp_bridge_calls_and_revokes_between_calls() {
    let (server, bridge, out, ran, _temp) = fixture(true).await;
    out.session.live.lock().unwrap().session_permission_turn = Some(out.turn.clone());
    let lease = bridge.activate("test", out.clone(), false).unwrap();
    let pending = {
        let bridge = bridge.clone();
        tokio::spawn(async move { call(&bridge, json!({})).await })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    assert_eq!(ran.load(Ordering::Relaxed), 0);
    out.session.set_session_permission(true);
    assert_eq!(pending.await.unwrap()["result"]["isError"], false);
    assert_eq!(call(&bridge, json!({})).await["result"]["isError"], false);
    assert_eq!(ran.load(Ordering::Relaxed), 2);
    out.session.set_session_permission(false);
    let pending = {
        let bridge = bridge.clone();
        tokio::spawn(async move { call(&bridge, json!({})).await })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    assert_eq!(ran.load(Ordering::Relaxed), 2);
    out.session.stop();
    assert_eq!(pending.await.unwrap()["result"]["isError"], true);
    drop(lease);
    server.shutdown().await;
}

struct ConfirmationProbe {
    session: Arc<Session>,
}
#[async_trait::async_trait]
impl Tool for ConfirmationProbe {
    fn name(&self) -> &str {
        "bridge_probe"
    }
    fn schema(&self) -> wisp_llm::ToolSchema {
        wisp_llm::ToolSchema::new(self.name(), "Probe", json!({}))
    }
    fn preview(&self, _: &Value) -> String {
        "share a specific browser tab".into()
    }
    fn read_only(&self) -> bool {
        true
    }
    async fn run(&self, _: &Value, env: &dyn ToolEnv) -> ToolResult {
        // An ACP update arriving during this call must not own its question.
        {
            let mut live = self.session.live.lock().unwrap();
            live.tool = "different_acp_tool".into();
            live.preview = "unrelated preview".into();
        }
        if env.confirm_explicit("Share this tab?").await {
            ToolResult::ok("shared")
        } else {
            ToolResult::fail("denied")
        }
    }
}

#[tokio::test]
async fn bridge_explicit_confirmation_keeps_its_call_identity_and_cleans_up_on_cancel() {
    let (server, bridge, out, _, temp) = fixture(false).await;
    bridge.offer(
        "test",
        temp.path(),
        vec![Box::new(ConfirmationProbe {
            session: out.session.clone(),
        })],
        vec![],
    );
    let mut full = out.as_ref().clone();
    full.full_access = true;
    out.session.live.lock().unwrap().session_permission_turn = Some(out.turn.clone());
    out.session.set_session_permission(true);
    let lease = bridge.activate("test", Arc::new(full), false).unwrap();
    let task = {
        let bridge = bridge.clone();
        tokio::spawn(async move { call(&bridge, json!({})).await })
    };
    wait_for(|| !out.session.live.lock().unwrap().approvals.is_empty()).await;
    {
        let live = out.session.live.lock().unwrap();
        let approval = &live.approvals.values().next().unwrap().0;
        assert_eq!(approval.tool, "bridge_probe");
        assert_eq!(approval.preview, "share a specific browser tab");
    }
    out.session.set_session_permission(true);
    assert_eq!(out.session.live.lock().unwrap().approvals.len(), 1);
    drop(lease);
    assert_eq!(task.await.unwrap()["result"]["isError"], true);
    assert!(out.session.live.lock().unwrap().approvals.is_empty());
    server.shutdown().await;
}

struct WaitingProbe {
    started: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}
struct Dropped(Arc<AtomicUsize>);
impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}
#[async_trait::async_trait]
impl Tool for WaitingProbe {
    fn name(&self) -> &str {
        "bridge_probe"
    }
    fn schema(&self) -> wisp_llm::ToolSchema {
        wisp_llm::ToolSchema::new(self.name(), "Probe", json!({}))
    }
    fn read_only(&self) -> bool {
        true
    }
    async fn run(&self, _: &Value, _: &dyn ToolEnv) -> ToolResult {
        let _drop = Dropped(self.dropped.clone());
        self.started.fetch_add(1, Ordering::Relaxed);
        std::future::pending().await
    }
}

#[tokio::test]
async fn bridge_stop_withdraw_and_replacement_cancel_inflight_and_queued_calls() {
    let (server, bridge, out, _, temp) = fixture(false).await;
    for action in ["stop", "withdraw", "replace", "new-turn"] {
        out.session.cancel.store(false, Ordering::Relaxed);
        out.session.live.lock().unwrap().turn_id = out.turn.clone();
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        bridge.offer(
            "test",
            temp.path(),
            vec![Box::new(WaitingProbe {
                started: started.clone(),
                dropped: dropped.clone(),
            })],
            vec![],
        );
        let _lease = bridge.activate("test", out.clone(), false).unwrap();
        let mut calls = Vec::new();
        for _ in 0..2 {
            let offer = bridge.offers.lock().unwrap()["test"].clone();
            calls.push(tokio::spawn(async move {
                reply(
                    &offer,
                    &json!({"id":1,"method":"tools/call","params":{"name":"bridge_probe"}}),
                )
                .await
                .unwrap()
            }));
        }
        wait_for(|| started.load(Ordering::Relaxed) == 1).await;
        match action {
            "stop" => out.session.cancel.store(true, Ordering::Relaxed),
            "withdraw" => bridge.withdraw("test"),
            "replace" => bridge.offer("test", temp.path(), vec![], vec![]),
            _ => out.session.live.lock().unwrap().turn_id = "later-turn".into(),
        }
        for call in calls {
            let result = tokio::time::timeout(std::time::Duration::from_secs(2), call)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result["result"]["isError"], true, "{action}: {result}");
        }
        assert_eq!(started.load(Ordering::Relaxed), 1);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
    }
    server.shutdown().await;
}
