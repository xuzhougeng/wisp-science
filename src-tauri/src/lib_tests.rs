use super::app_commands::parse_ssh_artifact_uri;
use super::app_updates::{update_check_from_release, GithubRelease};
use super::desktop_lifecycle::{should_activate_workspace_window, should_hide_workspace_on_close};
use super::session_commands::transcript_page_items;
use super::{
    begin_queued_cutin, branch_title, client_turn_error, coalesce_live_agent_events,
    copy_dir_recursive, drain_ui_events, enable_referenced_contexts, events_to_items,
    limit_persisted_ui_event, merge_pending_ui_event, message_uses_resource_bindings,
    messages_to_context_view_items, messages_to_items, navigation_allowed, parse_disabled_skills,
    parse_enabled_skill_names, parse_follow_up_questions, parse_skill_tags, persist_ui_events,
    provenance_ui_file_changes, receive_confirm_decision, resolve_acp_artifact_references,
    resolve_composer_references, resolve_reader_references, resolve_review_backend,
    resolve_workspace, session_runtime_status, should_hide_app_on_macos_close,
    should_persist_ui_event, take_next_queued_turn, user_message_start, AgentEvent,
    ComposerReferenceArg, McpConnection, McpHttpAuth, McpTransport, ProjectActivityLocks,
    QueuedItem, SessionRuntime, SkillInfo, StartupReport, StartupTimeline,
    MAX_PENDING_UI_EVENT_BYTES, UI_EVENT_BATCH_MAX_EVENTS, UI_STREAM_OUTPUT_MAX_BYTES,
    UI_TOOL_RESULT_MAX_CHARS,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};

#[test]
fn magpie_personal_settings_validation_uses_the_explicit_form() {
    // The settings editor deliberately bypasses the runtime override builder.
    let config = |key| {
        super::build_stored_provider_config(
            "openai",
            "https://personal.example/v1",
            key,
            "personal-model",
            1024,
            "",
            "",
            "personal-client",
            true,
            None,
            "",
            None,
        )
    };
    let cfg = config("personal-test-key").unwrap();
    assert_eq!(cfg.base_url, "https://personal.example/v1");
    assert_eq!(cfg.model, "personal-model");
    assert_eq!(cfg.api_key, "personal-test-key");
    assert!(config("").is_err());
}

/// Answers `count` chat requests and returns their JSON bodies.
async fn capture_chat_bodies(
    count: usize,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<Vec<serde_json::Value>>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for _ in 0..count {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let body = loop {
                let mut part = [0; 4096];
                let n = stream.read(&mut part).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&part[..n]);
                let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
                    continue;
                };
                let length: usize = String::from_utf8_lossy(&bytes[..end])
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                if bytes.len() >= end + 4 + length {
                    break serde_json::from_slice(&bytes[end + 4..end + 4 + length]).unwrap();
                }
            };
            bodies.push(body);
            let reply = r#"{"choices":[{"message":{"role":"assistant","content":"fixture-ok"},"finish_reason":"stop"}]}"#;
            stream
                .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes())
                .await
                .unwrap();
        }
        bodies
    });
    (address, task)
}

fn magpie_runtime(
    address: std::net::SocketAddr,
    info: serde_json::Value,
) -> super::magpie::Runtime {
    let text = serde_json::json!({
        "baseURL": format!("http://{address}/v1"),
        "apiKey": "gateway-test-key",
        "model": "fixture/reasoner",
        "modelInfo": info,
    });
    super::magpie::Runtime::new(wisp_llm::magpie::parse(text.to_string().as_bytes()).unwrap())
}

async fn magpie_turn_body(store: &wisp_store::Store, frame_id: &str) -> String {
    let settings = super::load_session_settings(store, frame_id).await;
    let cfg = super::build_provider_config(
        &settings.0,
        &settings.1,
        &settings.3,
        &settings.2,
        settings.4,
        &settings.5,
        &settings.6,
        &settings.7,
        settings.8,
        settings.9,
        &settings.10,
        Some(frame_id),
    )
    .unwrap();
    assert_eq!(cfg.model, "fixture/reasoner");
    assert_eq!(cfg.api_key, "gateway-test-key");
    // Each conversation is its own session on the gateway.
    assert_eq!(cfg.session_id, frame_id);
    assert_eq!(cfg.send_session_id, Some(true));
    assert_eq!(cfg.session_header_name, "X-Session-Id");
    let reply = wisp_llm::build(cfg)
        .complete(&[wisp_llm::Message::user("fixture")], &[])
        .await
        .unwrap();
    assert_eq!(reply.content, "fixture-ok");
    settings.5
}

#[tokio::test]
async fn magpie_session_effort_reaches_the_gateway_request() {
    let tmp = std::env::temp_dir().join(format!(
        "wisp_magpie_effort_{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    let store = wisp_store::Store::open(&tmp).await.unwrap();
    store.create_project("p", "project", "").await.unwrap();
    for frame in ["picked", "unsupported", "inherits"] {
        store
            .create_frame(frame, "p", "OPERON", "m1")
            .await
            .unwrap();
    }
    store
        .set_frame_reasoning_effort("picked", "p", Some("high"))
        .await
        .unwrap();
    store
        .set_frame_reasoning_effort("unsupported", "p", Some("max"))
        .await
        .unwrap();

    // Known levels: the conversation's choice when supported, else medium.
    let (address, bodies) = capture_chat_bodies(3).await;
    super::magpie::set_test_runtime(Some(magpie_runtime(
        address,
        serde_json::json!({"id": "fixture/reasoner", "context": 400000, "output": 64000, "efforts": ["low", "medium", "high"]}),
    )));
    let mut resolved = Vec::new();
    for frame in ["picked", "unsupported", "inherits"] {
        resolved.push(magpie_turn_body(&store, frame).await);
    }
    assert_eq!(resolved, ["high", "medium", "medium"]);
    let bodies = bodies.await.unwrap();
    let efforts: Vec<_> = bodies
        .iter()
        .map(|b| b["reasoning_effort"].clone())
        .collect();
    assert_eq!(efforts, ["high", "medium", "medium"]);
    assert!(bodies
        .iter()
        .all(|b| b["max_tokens"] == 64000 && b["model"] == "fixture/reasoner"));
    assert_eq!(super::magpie::context_window(), Some(400000));
    let info = serde_json::to_value(super::magpie::magpie_model_info().unwrap()).unwrap();
    assert_eq!(
        info,
        serde_json::json!({"model": "fixture/reasoner", "context_window": 400000, "max_tokens": 64000,
            "efforts": ["low", "medium", "high"], "default_effort": "medium"})
    );
    let ui: wisp_dto::MagpieModelDto = serde_json::from_value(info).unwrap();
    assert_eq!(ui.default_effort, "medium");

    // A snapshot for another model is ignored: no levels, so the provider
    // default applies even for a conversation that picked one earlier.
    let (address, bodies) = capture_chat_bodies(1).await;
    super::magpie::set_test_runtime(Some(magpie_runtime(
        address,
        serde_json::json!({"id": "fixture/previous", "output": 1000, "efforts": ["high"]}),
    )));
    assert_eq!(magpie_turn_body(&store, "picked").await, "");
    let body = &bodies.await.unwrap()[0];
    assert!(body.get("reasoning_effort").is_none());
    assert_eq!(body["max_tokens"], 8192);
    assert_eq!(
        super::magpie::magpie_model_info()
            .map(|info| serde_json::to_value(info).unwrap()["efforts"].clone()),
        Some(serde_json::json!([]))
    );
    super::magpie::set_test_runtime(None);
    drop(store);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn local_gateways_accept_an_empty_api_key_but_remote_hosts_do_not() {
    let config = |provider: &str, url: &str| {
        super::build_stored_provider_config(
            provider, url, "", "model", 1024, "", "", "", true, None, "", None,
        )
    };
    for url in [
        "http://127.0.0.1:3425/v1",
        "http://localhost:11434/v1",
        "http://[::1]:8080",
    ] {
        let cfg = config("openai", url).unwrap();
        assert!(cfg.api_key.is_empty(), "{url}");
        assert!(config("anthropic", url).is_ok(), "{url}");
    }
    for url in [
        "https://api.deepseek.com",
        "http://192.168.1.5:3425/v1",
        "http://localhost.example.com/v1",
    ] {
        assert!(config("openai", url).is_err(), "{url}");
    }
    // Subscriptions never fall back to an empty token.
    assert!(config("openai_codex", "http://127.0.0.1:3425").is_err());
}

#[test]
fn model_request_scope_survives_rebuilds_and_standalone_calls_are_isolated() {
    let config = |session_id| {
        super::build_provider_config(
            "openai",
            "https://opencode.ai/zen/go/v1",
            "fake-key",
            "kimi-k3",
            1024,
            "",
            "",
            "",
            true,
            None,
            "",
            session_id,
        )
        .unwrap()
    };
    assert_eq!(config(Some("frame-a")).session_id, "frame-a");
    assert_eq!(
        config(Some("frame-a")).session_id,
        config(Some("frame-a")).session_id
    );
    assert_ne!(
        config(Some("frame-a")).session_id,
        config(Some("frame-b")).session_id
    );
    assert_ne!(config(None).session_id, config(None).session_id);
}

#[test]
fn model_identity_policy_is_preserved_and_header_names_are_validated() {
    let config = |name| {
        super::build_provider_config(
            "openai",
            "https://gateway.example/v1",
            "fake-key",
            "model",
            1024,
            "",
            "",
            "retained-client/1.0",
            false,
            Some(true),
            name,
            Some("frame-test"),
        )
    };
    let cfg = config("X-Custom-Session").unwrap();
    assert!(!cfg.send_user_agent);
    assert_eq!(cfg.send_session_id, Some(true));
    assert_eq!(cfg.session_header_name, "x-custom-session");
    assert_eq!(cfg.user_agent, "retained-client/1.0");
    assert_eq!(cfg.session_id, "frame-test");
    assert!(config("Authorization").is_err());
    assert!(config("x-session\r\nx-injected").is_err());
}

#[test]
fn model_user_agent_is_validated_before_building_a_provider() {
    let config = |value| {
        super::build_provider_config(
            "openai",
            "https://example.test/v1",
            "test-key",
            "test-model",
            1024,
            "",
            "",
            value,
            true,
            None,
            "",
            None,
        )
    };
    assert_eq!(
        config("  research-client/1.0  ").unwrap().user_agent,
        "research-client/1.0"
    );
    assert_eq!(config("").unwrap().user_agent, "");
    assert!(config("client\r\nX-Injected: value")
        .unwrap_err()
        .contains("User-Agent"));
}

#[test]
fn xai_subscription_uses_chat_completions_and_only_sends_its_token_to_x_ai() {
    let config = |url, key| {
        super::build_provider_config(
            "xai-oauth",
            url,
            key,
            "grok-4.6",
            1024,
            "",
            "",
            "",
            true,
            None,
            "",
            None,
        )
    };
    let cfg = config("https://api.x.ai/v1", "xai-access").unwrap();
    assert!(matches!(cfg.kind, wisp_llm::ProviderKind::OpenAiCompatible));
    assert!(config("https://gateway.example/v1", "xai-access").is_err());
    assert!(config("https://api.x.ai/v1", "")
        .unwrap_err()
        .contains("login xai"));
}

#[tokio::test]
async fn exploration_creation_shares_project_activity_but_serializes_round_initialization() {
    let locks = Arc::new(ProjectActivityLocks::default());
    let running_candidate = locks.project("project").read_owned().await;
    let first_creation = locks.exploration_creation("project").lock_owned().await;

    let waiting_locks = locks.clone();
    let second_creation = tokio::spawn(async move {
        let _activity = waiting_locks
            .project("project")
            .try_read_owned()
            .expect("a sibling exploration may share project activity");
        let _creation = waiting_locks
            .exploration_creation("project")
            .lock_owned()
            .await;
    });
    tokio::task::yield_now().await;
    assert!(
        !second_creation.is_finished(),
        "checkpoint initialization must remain serialized"
    );

    drop(first_creation);
    tokio::time::timeout(std::time::Duration::from_secs(1), second_creation)
        .await
        .expect("the second creation should wait instead of reporting ProjectBusy")
        .unwrap();
    assert!(
        locks.project("project").try_write_owned().is_err(),
        "round settlement must stay exclusive while a candidate is active"
    );
    drop(running_candidate);
    assert!(locks.project("project").try_write_owned().is_ok());
}

#[tokio::test]
async fn native_confirmation_waits_for_an_explicit_response() {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let decision = receive_confirm_decision(receiver);
    tokio::pin!(decision);

    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut decision)
            .await
            .is_err(),
        "an unanswered permission request must remain blocked"
    );
    sender.send(wisp_tools::ConfirmDecision::Approved).unwrap();
    assert_eq!(decision.await, wisp_tools::ConfirmDecision::Approved);
}

#[test]
fn client_turn_error_prefixes_only_started_turns() {
    assert_eq!(client_turn_error(false, "no model"), "no model");
    assert_eq!(
        client_turn_error(true, "api: 400 max tokens"),
        "[turn-started] api: 400 max tokens"
    );
}

#[test]
fn resource_conflict_confirmation_has_dedicated_ui_payload_and_no_saved_grant() {
    let message = format!(
        "{}Analysis · abc123 is using `plot.R`. Approve to wait.",
        super::resource_leases::CONFIRM_PREFIX
    );
    let (tool, preview) = super::parse_confirm_payload(&message);
    assert_eq!(tool, super::resource_leases::CONFIRM_TOOL);
    assert!(preview.contains("plot.R"));
    assert!(super::approval_grant_key(&message).is_none());
}

#[test]
fn dangerous_command_preview_keeps_the_whole_command() {
    let (tool, preview) = super::parse_confirm_payload(
        "Dangerous command detected (delete): rm -r ~/data # note: ok",
    );
    assert_eq!(tool, "shell");
    assert_eq!(preview, "rm -r ~/data # note: ok");
}

#[test]
fn follow_up_parser_rejects_inverted_bracket_range() {
    assert!(super::parse_follow_up_questions("see x] then [").is_err());
    assert_eq!(
        super::parse_follow_up_questions(r#"ok ["a", "b", "c"]"#).unwrap(),
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
}

#[test]
fn mcp_app_tool_confirm_payload_parses_and_keys_a_grant() {
    let message =
        "Run tool 'figure_preview_exact' from MCP App 'Figure Library' (connector 'figure-library')?";
    let (tool, preview) = super::parse_confirm_payload(message);
    assert_eq!(tool, "figure_preview_exact");
    assert_eq!(preview, "");
    let key = super::mcp_app_approval_grant_key("figure-library", "figure_preview_exact").unwrap();
    assert_eq!(key.kind, "mcp_app_tool");
    assert_eq!(key.target, "figure-library:figure_preview_exact");
    let other = super::mcp_app_approval_grant_key("other-server", "figure_preview_exact").unwrap();
    assert_ne!(key, other);
    // Agent Always-allow grants stay tool-name scoped and do not match App grants.
    let agent = super::approval_grant_key("Run tool 'figure_preview_exact'?").unwrap();
    assert_eq!(agent.kind, "tool");
    assert_ne!(agent, key);
    let (tool, _) = super::parse_confirm_payload("Run tool 'python'?");
    assert_eq!(tool, "python");
}

#[test]
fn mcp_app_approval_grant_key_separates_bundled_connectors() {
    assert!(super::mcp_app_approval_grant_key("", "echo").is_none());
    assert!(super::mcp_app_approval_grant_key("   ", "echo").is_none());
    let dev =
        super::mcp_app_approval_grant_key(super::BUNDLED_DEV_MCP_CONNECTOR_ID, "echo").unwrap();
    let bio = super::mcp_app_approval_grant_key("mcp_bio", "echo").unwrap();
    assert_eq!(dev.target, "dev-mcp:echo");
    assert_eq!(bio.target, "mcp_bio:echo");
    assert_ne!(dev, bio);
    assert_ne!(dev.target, "_:echo");
    assert_ne!(bio.target, "_:echo");
}

/// One MCP server behind an App bridge: answers only its own tool and reports
/// which connector served the call, so a crossed route is visible in the result.
struct FakeAppServer {
    connector_id: String,
    tool: String,
    delay: Option<std::time::Duration>,
}

#[async_trait::async_trait]
impl wisp_tools::McpAppServer for FakeAppServer {
    fn connector_id(&self) -> &str {
        &self.connector_id
    }
    fn app_name(&self) -> &str {
        &self.connector_id
    }
    fn require_approval(&self) -> bool {
        false
    }
    fn tools(&self) -> Vec<serde_json::Value> {
        vec![serde_json::json!({ "name": self.tool, "inputSchema": { "type": "object" } })]
    }
    fn visible_to_app(&self, name: &str) -> bool {
        name == self.tool
    }
    fn read_only(&self, _name: &str) -> bool {
        true
    }
    async fn call_tool(
        &self,
        name: &str,
        _arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if name != self.tool {
            return Err(format!("tool '{name}' is not on this server"));
        }
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        Ok(serde_json::json!({
            "content": [],
            "structuredContent": { "servedBy": self.connector_id },
            "isError": false,
        }))
    }
}

fn fake_app_bridge(frame_id: &str, connector_id: &str, tool: &str) -> super::McpAppToolBridge {
    super::McpAppToolBridge {
        generation: 0,
        frame_id: frame_id.into(),
        server: Arc::new(FakeAppServer {
            connector_id: connector_id.into(),
            tool: tool.into(),
            delay: None,
        }),
        limiter: super::McpAppCallLimiter::with_limits(1, 8, std::time::Duration::from_secs(10)),
    }
}

#[tokio::test]
async fn parallel_mcp_app_instances_keep_separate_bridges() {
    let bridges = super::McpAppBridges::default();
    let figures = "mcp-app:session-a:figures";
    let motif = "mcp-app:session-b:motif";
    bridges.register(
        figures.into(),
        fake_app_bridge("session-a", "figure-library", "figure_preview_exact"),
    );
    bridges.register(
        motif.into(),
        fake_app_bridge("session-b", "motif", "motif_refresh"),
    );

    // Each instance resolves to the connection that presented it, and neither
    // can reach the sibling App's tool.
    let first = bridges.get(figures).unwrap();
    let second = bridges.get(motif).unwrap();
    assert_eq!(first.frame_id, "session-a");
    assert_eq!(second.frame_id, "session-b");
    assert!(first.server.visible_to_app("figure_preview_exact"));
    assert!(!first.server.visible_to_app("motif_refresh"));
    let served = first
        .server
        .call_tool("figure_preview_exact", &serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(served["structuredContent"]["servedBy"], "figure-library");
    let served = second
        .server
        .call_tool("motif_refresh", &serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(served["structuredContent"]["servedBy"], "motif");

    // Limiters are per instance: saturating one App must not rate-limit another.
    let _busy = first.limiter.try_acquire().unwrap();
    assert!(first.limiter.try_acquire().is_err());
    assert!(second.limiter.try_acquire().is_ok());

    // Teardown revokes only that instance; deleting a session revokes only its
    // own frame's bridges.
    assert!(bridges.close(figures));
    assert!(bridges.get(figures).is_none());
    assert!(bridges.get(motif).is_some());
    bridges.remove_for_frame("session-a");
    assert!(bridges.get(motif).is_some());
    bridges.remove_for_frame("session-b");
    assert!(bridges.get(motif).is_none());
}

#[test]
fn mcp_app_stale_cleanup_cannot_remove_replacement_generation() {
    let bridges = super::McpAppBridges::default();
    let id = "mcp-app:session-a:figures";
    bridges.register(
        id.into(),
        fake_app_bridge("session-a", "figure-library", "preview"),
    );
    let old = bridges.get(id).unwrap().generation;
    bridges.register(
        id.into(),
        fake_app_bridge("session-a", "figure-library", "preview"),
    );
    let new = bridges.get(id).unwrap().generation;
    assert_ne!(old, new);
    assert!(!bridges.close_generation(id, Some(old)));
    assert!(bridges.close_generation(id, Some(new)));
}

#[tokio::test]
async fn mcp_app_host_timeout_fails_only_the_call() {
    let server = FakeAppServer {
        connector_id: "figure-library".into(),
        tool: "figure_preview_exact".into(),
        delay: Some(std::time::Duration::from_millis(80)),
    };
    let error = super::invoke_mcp_app_server_tool(
        &server,
        "figure_preview_exact",
        &serde_json::json!({}),
        Some(std::time::Duration::from_millis(15)),
    )
    .await
    .unwrap_err();
    assert!(error.contains("timed out after"));

    let fast = FakeAppServer {
        connector_id: "figure-library".into(),
        tool: "figure_preview_exact".into(),
        delay: None,
    };
    let result = super::invoke_mcp_app_server_tool(
        &fast,
        "figure_preview_exact",
        &serde_json::json!({}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result["structuredContent"]["servedBy"], "figure-library");
}

#[test]
fn mcp_app_call_limiter_caps_concurrency() {
    let limiter = super::McpAppCallLimiter::with_limits(2, 8, std::time::Duration::from_secs(10));
    let first = limiter.try_acquire().unwrap();
    let second = limiter.try_acquire().unwrap();
    assert!(limiter.try_acquire().is_err());
    drop(first);
    assert!(limiter.try_acquire().is_ok());
    drop(second);
}

#[test]
fn mcp_app_call_limiter_caps_rate() {
    let limiter = super::McpAppCallLimiter::with_limits(8, 2, std::time::Duration::from_secs(10));
    let _first = limiter.try_acquire().unwrap();
    let _second = limiter.try_acquire().unwrap();
    let error = limiter.try_acquire().unwrap_err();
    assert!(error.contains("rate limited"));
}

#[test]
fn mcp_app_context_is_latest_only_and_session_scoped() {
    let first = super::normalize_mcp_app_context(
        "Motif for Claude Science",
        serde_json::json!({
            "content": [{"type": "text", "text": "Active record: pET-28a(+)"}],
            "structuredContent": {"recordId": "pet-28a", "length": 5369}
        }),
    )
    .unwrap();
    let runtime = super::SessionRuntime::new();
    let other_runtime = super::SessionRuntime::new();
    runtime.set_mcp_app_context("mcp-app:session-a:motif".into(), first);

    let injection = runtime.mcp_app_context_injection().unwrap();
    assert!(injection.contains("Motif for Claude Science"));
    assert!(injection.contains("Active record: pET-28a(+)"));
    assert!(injection.contains(r#""length":5369"#));
    assert!(other_runtime.mcp_app_context_injection().is_none());

    let replacement = super::normalize_mcp_app_context(
        "Motif for Claude Science",
        serde_json::json!({
            "content": [{"type": "text", "text": "Active record: pBR322"}]
        }),
    )
    .unwrap();
    runtime.set_mcp_app_context("mcp-app:session-a:motif".into(), replacement);
    let injection = runtime.mcp_app_context_injection().unwrap();
    assert!(injection.contains("Active record: pBR322"));
    assert!(!injection.contains("pET-28a"));

    runtime.set_mcp_app_context("mcp-app:session-a:motif".into(), None);
    assert!(runtime.mcp_app_context_injection().is_none());
}

#[test]
fn mcp_app_context_update_keeps_live_state_and_composer_event_together() {
    let runtime = SessionRuntime::new();
    let other = SessionRuntime::new();
    let instance = "mcp-app:session-a:ui://figures/view";
    for text in ["First selected figure", "Replacement selected figure"] {
        let context = super::normalize_mcp_app_context(
            "Scientific Figure Library",
            serde_json::json!({
                "content": [{"type": "text", "text": text}],
                "structuredContent": {"templateId": "selected", "apiKey": "hidden"}
            }),
        )
        .unwrap();
        let event = super::apply_mcp_app_context_update(
            Some(&runtime),
            instance.into(),
            "Scientific Figure Library".into(),
            context,
        )
        .unwrap();
        let AgentEvent::AppContextUpdate {
            frame_id,
            context_id,
            instance_id,
            app_name,
            update_mode,
            state,
            summary,
            structured_preview,
        } = event
        else {
            panic!("context must produce a composer event, not a turn event");
        };
        assert_eq!(frame_id, "session-a");
        assert_eq!(context_id, instance);
        assert_eq!(instance_id, instance);
        assert_eq!(app_name, "Scientific Figure Library");
        assert_eq!(update_mode, "replace");
        assert_eq!(state, "active");
        assert_eq!(summary, text);
        assert!(!structured_preview.unwrap().contains("hidden"));
        assert!(runtime.mcp_app_context_injection().unwrap().contains(text));
        assert!(other.mcp_app_context_injection().is_none());
        assert!(super::should_persist_ui_event(
            &AgentEvent::AppContextUpdate {
                frame_id,
                context_id,
                instance_id,
                app_name,
                update_mode,
                state,
                summary,
                structured_preview: None,
            }
        ));
    }
    assert!(!runtime
        .mcp_app_context_injection()
        .unwrap()
        .contains("First selected figure"));
    let event = super::apply_mcp_app_context_update(
        Some(&runtime),
        instance.into(),
        "Scientific Figure Library".into(),
        None,
    )
    .unwrap();
    assert!(matches!(event, AgentEvent::AppContextUpdate {
        state, update_mode, summary, structured_preview: None, ..
    } if state == "cleared" && update_mode == "clear" && summary.is_empty()));
    assert!(runtime.mcp_app_context_injection().is_none());
}

#[test]
fn mcp_app_context_update_handles_released_runtime_and_invalid_identity() {
    let instance = "mcp-app:session-a:ui://figures/view";
    assert!(matches!(super::apply_mcp_app_context_update(
        None, instance.into(), "Figures".into(), None,
    ).unwrap(), AgentEvent::AppContextUpdate { state, .. } if state == "cleared"));
    let runtime = SessionRuntime::new();
    let context = || {
        super::normalize_mcp_app_context(
            "Figures",
            serde_json::json!({"content": [{"type": "text", "text": "selected"}]}),
        )
        .unwrap()
    };
    assert!(super::apply_mcp_app_context_update(
        None,
        instance.into(),
        "Figures".into(),
        context()
    )
    .is_err());
    assert!(super::apply_mcp_app_context_update(
        Some(&runtime),
        "invalid".into(),
        "Figures".into(),
        context()
    )
    .is_err());
    assert!(runtime.mcp_app_context_injection().is_none());
}

#[test]
fn mcp_app_context_update_bounds_notice_without_truncating_model_state() {
    let runtime = SessionRuntime::new();
    let text = "a".repeat(super::MAX_MCP_APP_NOTICE_TEXT_BYTES + 100);
    let context = super::normalize_mcp_app_context(
        "Figures", serde_json::json!({
            "content": [{"type": "text", "text": text}],
            "structuredContent": {"selection": "b".repeat(super::MAX_MCP_APP_NOTICE_STRUCTURED_BYTES + 100)}
        }),
    ).unwrap();
    let event = super::apply_mcp_app_context_update(
        Some(&runtime),
        "mcp-app:session-a:figures".into(),
        "Figures".into(),
        context,
    )
    .unwrap();
    let AgentEvent::AppContextUpdate {
        summary,
        structured_preview,
        ..
    } = event
    else {
        panic!();
    };
    assert_eq!(summary.len(), super::MAX_MCP_APP_NOTICE_TEXT_BYTES);
    assert_eq!(
        structured_preview.unwrap().len(),
        super::MAX_MCP_APP_NOTICE_STRUCTURED_BYTES
    );
    assert!(runtime.mcp_app_context_injection().unwrap().contains(&text));
}

#[test]
fn mcp_app_context_notice_projects_text_and_structured_preview() {
    let context = super::normalize_mcp_app_context(
        "  Motif   for   Claude  ",
        serde_json::json!({
            "content": [
                {"type": "text", "text": "  Active record: pET-28a(+)  "},
                {"type": "text", "text": "Use it for the next figure."}
            ],
            "structuredContent": {"recordId": "pet-28a", "length": 5369}
        }),
    )
    .unwrap()
    .unwrap();

    assert_eq!(context.app_name, "Motif for Claude");
    assert_eq!(
        context.summary,
        "Active record: pET-28a(+)\n\nUse it for the next figure."
    );
    let preview: serde_json::Value =
        serde_json::from_str(context.structured_preview.as_deref().unwrap()).unwrap();
    assert_eq!(preview["recordId"], "pet-28a");
    assert_eq!(preview["length"], 5369);
    assert!(context.body.contains("Structured state:"));
}

#[test]
fn mcp_app_context_notice_redacts_generic_sensitive_preview_fields() {
    let context = super::normalize_mcp_app_context(
        "Motif",
        serde_json::json!({
            "content": [{"type": "text", "text": "safe"}],
            "structuredContent": {
                "recordId": "pet-28a",
                "apiKey": "do-not-display",
                "nested": {"access_token": "also-hidden", "label": "visible"}
            }
        }),
    )
    .unwrap()
    .unwrap();
    let preview = context.structured_preview.unwrap();
    assert!(preview.contains("pet-28a"));
    assert!(preview.contains("visible"));
    assert!(!preview.contains("do-not-display"));
    assert!(!preview.contains("also-hidden"));
    assert!(context.body.contains("do-not-display"));
}

#[test]
fn mcp_app_context_rejects_unsupported_and_oversized_payloads() {
    let unsupported = super::normalize_mcp_app_context(
        "Motif",
        serde_json::json!({
            "content": [{"type": "image", "data": "AA==", "mimeType": "image/png"}]
        }),
    )
    .unwrap_err();
    assert!(unsupported.contains("only text"));

    let oversized = super::normalize_mcp_app_context(
        "Motif",
        serde_json::json!({
            "content": [{
                "type": "text",
                "text": "A".repeat(super::MAX_MCP_APP_CONTEXT_BYTES)
            }]
        }),
    )
    .unwrap_err();
    assert!(oversized.contains("64 KiB"));
}

#[test]
fn mcp_app_instance_id_carries_its_session() {
    assert_eq!(
        super::mcp_app_frame_id("mcp-app:session-a:ui://motif/workbench.html").unwrap(),
        "session-a"
    );
    assert!(super::mcp_app_frame_id("not-an-app").is_err());
}

#[test]
fn mcp_app_instance_id_reuses_resource_uri_across_presentations() {
    let open = serde_json::json!({
        "tool": { "name": "figure_open", "title": "Open Scientific Figure Library" },
        "resource": { "uri": "ui://figure/library.html" },
    });
    let search = serde_json::json!({
        "tool": { "name": "figure_search", "title": "Search scientific figure templates" },
        "resource": { "uri": "ui://figure/library.html?q=survival#hits" },
    });
    assert_eq!(
        super::mcp_app_instance_id("session-a", &open),
        "mcp-app:session-a:ui://figure/library.html"
    );
    assert_eq!(
        super::mcp_app_instance_id("session-a", &search),
        super::mcp_app_instance_id("session-a", &open)
    );
    assert_eq!(
        super::mcp_app_identity(&serde_json::json!({ "tool": { "name": "open_app" } })),
        "open_app"
    );
}

#[test]
fn replacing_an_mcp_app_bridge_keeps_one_instance() {
    let bridges = super::McpAppBridges::default();
    let instance_id = super::mcp_app_instance_id(
        "session-a",
        &serde_json::json!({
            "resource": { "uri": "ui://figure/library.html" },
            "tool": { "name": "figure_open" },
        }),
    );
    bridges.register(
        instance_id.clone(),
        fake_app_bridge("session-a", "figure-library", "figure_open"),
    );
    bridges.register(
        instance_id.clone(),
        fake_app_bridge("session-a", "figure-library", "figure_search"),
    );
    let bridge = bridges.get(&instance_id).unwrap();
    assert_eq!(bridge.server.connector_id(), "figure-library");
    assert!(bridge.server.visible_to_app("figure_search"));
    assert!(!bridge.server.visible_to_app("figure_open"));
}

#[test]
fn image_helper_loads_supported_extension_for_model_input() {
    let root = std::env::temp_dir().join(format!("wisp_message_images_{}", uuid::Uuid::new_v4()));
    let uploads = root.join("uploads");
    std::fs::create_dir_all(&uploads).unwrap();
    std::fs::write(
        uploads.join("plot.PNG"),
        include_bytes!("../../crates/wisp-core/tests/fixtures/1x1.png"),
    )
    .unwrap();
    std::fs::write(uploads.join("notes.txt"), b"notes").unwrap();

    // Small images do not need the UI confirmation path; exercise the shared
    // loader directly through its image helper here.
    let result = wisp_tools::image::view_image(&uploads.join("plot.PNG").to_string_lossy());
    let images = result.images;

    assert_eq!(images.len(), 1);
    assert!(images[0].data_url.starts_with("data:image/png;base64,"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn image_resize_confirmation_has_dedicated_card_kind() {
    assert_eq!(
        super::parse_confirm_payload(&format!(
            "{}Resize {}",
            wisp_tools::image::RESIZE_CONFIRM_PREFIX,
            "plot.png"
        )),
        ("image_resize".into(), "Resize plot.png".into())
    );
}

#[test]
fn configured_image_generation_tool_is_available_without_a_specialist() {
    let root = std::env::temp_dir().join(format!("wisp_image_tool_agent_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let skills = Arc::new(wisp_skills::SkillIndex::load(&[]));
    let memory = Arc::new(wisp_core::MemoryManager::new(&root));
    let mut agent = wisp_core::Agent::new(
        wisp_llm::ProviderConfig::openai("http://127.0.0.1:9/v1", "sk-chat-test", "chat-model"),
        skills,
        memory,
        root.clone(),
        128_000,
        4,
        false,
        None,
    );

    super::add_configured_image_generation_tool(
        &mut agent,
        Some((
            "https://api.openai.com/v1".into(),
            "gpt-image-2".into(),
            "sk-image-test".into(),
            super::models::ImageGenerationOptions::default(),
        )),
        Some("none".into()),
        "frame-test",
    );

    assert!(agent.tools.get("generate_image").is_some());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn live_agent_settings_refresh_max_iter_on_reused_agent() {
    // Mid-session Settings changes must not stay stuck at construction time.
    let root = std::env::temp_dir().join(format!("wisp_live_max_iter_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let skills = Arc::new(wisp_skills::SkillIndex::load(&[]));
    let memory = Arc::new(wisp_core::MemoryManager::new(&root));
    let mut agent = wisp_core::Agent::new(
        wisp_llm::ProviderConfig::openai("http://127.0.0.1:9/v1", "sk-chat-test", "chat-model"),
        skills,
        memory,
        root.clone(),
        128_000,
        100,
        false,
        None,
    );
    assert_eq!(agent.max_iter, 100);

    super::apply_live_agent_settings(&mut agent, 0, true, 80, true, 7);
    assert_eq!(agent.max_iter, 0);
    agent.ctx.append_user("u".repeat(280_000)); // ≈70K of the 128K window
    assert!(!agent.ctx.needs_auto_compact());

    super::apply_live_agent_settings(&mut agent, 50, true, 50, false, 10);
    assert_eq!(agent.max_iter, 50);
    assert!(agent.ctx.needs_auto_compact());
    assert_eq!(super::clamp_auto_compact_percent(0), 10);
    assert_eq!(super::clamp_auto_compact_percent(500), 95);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn llm_dispatch_debug_detects_cached_model_mismatch() {
    assert!(!super::llm_model_mismatch("glm-5.2", "GLM-5.2"));
    assert!(super::llm_model_mismatch("gpt-5.6-luna", "glm-5.2"));
}

fn reviewer_with_backend(
    backend: Option<crate::review::ReviewBackendConfig>,
) -> crate::specialists::Specialist {
    let mut reviewer = crate::specialists::builtin_reviewer();
    reviewer.review_backend = backend;
    reviewer
}

#[test]
fn reviewer_follow_session_resolves_acp_or_default_http() {
    let reviewer = reviewer_with_backend(Some(crate::review::ReviewBackendConfig::FollowSession));
    assert_eq!(
        resolve_review_backend(&reviewer, Some("acp-codex")),
        Some(crate::review::ReviewBackendConfig::AcpAgent {
            profile_id: "acp-codex".into(),
        })
    );
    assert_eq!(
        resolve_review_backend(&reviewer, None),
        Some(crate::review::ReviewBackendConfig::HttpModel {
            profile_id: String::new(),
        })
    );
}

#[test]
fn reviewer_explicit_backend_does_not_follow_session() {
    let reviewer = reviewer_with_backend(Some(crate::review::ReviewBackendConfig::HttpModel {
        profile_id: "http-reviewer".into(),
    }));
    assert_eq!(
        resolve_review_backend(&reviewer, Some("acp-codex")),
        Some(crate::review::ReviewBackendConfig::HttpModel {
            profile_id: "http-reviewer".into(),
        })
    );
}

#[tokio::test]
async fn auto_review_is_off_by_default_and_persists_changes() {
    let dir = std::env::temp_dir().join(format!("wisp_auto_review_{}", uuid::Uuid::new_v4()));
    let store = wisp_store::Store::open(&dir.join("wisp.sqlite"))
        .await
        .unwrap();

    // The pre-#1293 global flag the composer used to write must not leak into
    // new sessions as their default.
    store
        .set_setting("auto_review_enabled", "true")
        .await
        .unwrap();
    assert!(!super::load_auto_review_enabled(&store, "a").await);
    super::save_auto_review_enabled(&store, "a", true)
        .await
        .unwrap();
    assert!(super::load_auto_review_enabled(&store, "a").await);
    // The whole point: session "a" stays on its own.
    assert!(!super::load_auto_review_enabled(&store, "b").await);
    // The settings-pane default only applies to sessions without their own flag.
    super::save_default_auto_review_enabled(&store, true)
        .await
        .unwrap();
    assert!(super::load_auto_review_enabled(&store, "b").await);
    super::save_auto_review_enabled(&store, "b", false)
        .await
        .unwrap();
    assert!(!super::load_auto_review_enabled(&store, "b").await);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn update_check_accepts_v_prefixed_newer_release() {
    let result = update_check_from_release(
        "0.9.0",
        GithubRelease {
            tag_name: "v0.10.0".into(),
            html_url: "https://github.com/xuzhougeng/wisp-science/releases/tag/v0.10.0".into(),
            body: "## What's new\n- release notes".into(),
        },
    )
    .unwrap();

    assert!(result.update_available);
    assert_eq!(result.latest_version, "0.10.0");
    assert_eq!(result.notes, "## What's new\n- release notes");
    assert!(!result.install_supported);
}

#[test]
fn update_check_does_not_downgrade() {
    let result = update_check_from_release(
        "1.2.0",
        GithubRelease {
            tag_name: "v1.1.9".into(),
            html_url: "https://example.invalid/release".into(),
            body: String::new(),
        },
    )
    .unwrap();

    assert!(!result.update_available);
}

#[test]
fn ui_locale_follows_the_system_until_a_preference_is_saved() {
    // No saved preference: the system's language decides.
    assert_eq!(super::resolve_locale(None, Some("zh-Hans-CN")), "zh");
    assert_eq!(super::resolve_locale(Some("  "), Some("zh_CN.UTF-8")), "zh");
    assert_eq!(super::resolve_locale(None, Some("en-US")), "en");
    assert_eq!(super::resolve_locale(None, Some("fr-FR")), "en");
    assert_eq!(super::resolve_locale(None, None), "en");
    // A saved preference always wins over the system.
    assert_eq!(super::resolve_locale(Some("en"), Some("zh-Hans")), "en");
    assert_eq!(super::resolve_locale(Some("zh-CN"), Some("en-US")), "zh");
}

#[test]
fn posix_language_skips_unset_and_c_locales() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    };
    assert_eq!(
        super::posix_language(env(&[("LC_ALL", "C"), ("LANG", "zh_CN.UTF-8")])),
        Some("zh_CN.UTF-8".into())
    );
    assert_eq!(
        super::posix_language(env(&[("LC_MESSAGES", "en_GB.UTF-8"), ("LANG", "zh_CN")])),
        Some("en_GB.UTF-8".into())
    );
    assert_eq!(super::posix_language(env(&[("LANG", "POSIX")])), None);
}

#[cfg(target_os = "macos")]
#[test]
fn mac_menu_locale_uses_saved_zh_labels() {
    let labels = super::mac_menu_labels(super::AppMenuLocale::from_tag("zh-CN"));
    assert_eq!(labels.help, "帮助");
    assert_eq!(labels.check_updates, "检查更新…");
    assert_eq!(labels.copy, "复制");
    assert_eq!(labels.paste, "粘贴");
    assert_eq!(labels.select_all, "全选");
}

#[cfg(target_os = "macos")]
#[test]
fn mac_menu_locale_includes_english_edit_labels() {
    let labels = super::mac_menu_labels(super::AppMenuLocale::from_tag("en"));
    assert_eq!(labels.undo, "Undo");
    assert_eq!(labels.redo, "Redo");
    assert_eq!(labels.cut, "Cut");
    assert_eq!(labels.copy, "Copy");
    assert_eq!(labels.paste, "Paste");
    assert_eq!(labels.select_all, "Select All");
}

#[test]
fn mac_menu_action_maps_update_and_settings_ids() {
    assert_eq!(super::mac_menu_action("action.new-window", false), None);
    assert_eq!(super::mac_menu_action("action.new", false), None);
    assert_eq!(super::mac_menu_action("action.projects", false), None);
    assert_eq!(
        super::mac_menu_action("action.check-updates", true),
        Some("check-updates")
    );
    assert_eq!(
        super::mac_menu_action("action.star-us", true),
        Some("star-us")
    );
    assert_eq!(
        super::mac_menu_action("action.settings", true),
        Some("settings")
    );
    assert_eq!(
        super::mac_menu_action("action.new-window", true),
        Some("new-window")
    );
    assert_eq!(super::mac_menu_action("action.unknown", true), None);
}

#[test]
fn reloaded_tool_items_keep_notebook_source() {
    let mut assistant = wisp_llm::Message::assistant("");
    assistant.tool_calls = vec![
        wisp_llm::ToolCall {
            id: "call-python".into(),
            kind: "function".into(),
            function: wisp_llm::FunctionCall {
                name: "python".into(),
                arguments: r#"{"code":"print(1)"}"#.into(),
            },
        },
        wisp_llm::ToolCall {
            id: "call-r".into(),
            kind: "function".into(),
            function: wisp_llm::FunctionCall {
                name: "r".into(),
                arguments: r#"{"code":"summary(data)"}"#.into(),
            },
        },
    ];
    let result = wisp_llm::Message::tool("call-python", "python", "1");
    let r_result = wisp_llm::Message::tool("call-r", "r", "summary");

    let items = messages_to_items(&[assistant, result, r_result]);

    assert_eq!(items.len(), 2);
    assert_eq!(items[0].tool_name.as_deref(), Some("python"));
    assert_eq!(items[0].input.as_deref(), Some("print(1)"));
    assert_eq!(items[0].text, "1");
    assert_eq!(items[1].tool_name.as_deref(), Some("r"));
    assert_eq!(items[1].input.as_deref(), Some("summary(data)"));
    assert_eq!(items[1].text, "summary");
}

#[test]
fn reloaded_image_generation_retains_the_preview_path() {
    let mut assistant = wisp_llm::Message::assistant("");
    assistant.tool_calls = vec![wisp_llm::ToolCall {
        id: "image-call".into(),
        kind: "function".into(),
        function: wisp_llm::FunctionCall {
            name: "generate_image".into(),
            arguments: r#"{"path":"figures/counts.png","prompt":"counts"}"#.into(),
        },
    }];
    let items = messages_to_items(&[
        assistant,
        wisp_llm::Message::tool("image-call", "generate_image", "Saved figures/counts.png"),
    ]);
    assert_eq!(items[0].input.as_deref(), Some("figures/counts.png"));
    let bytes = serde_json::to_value(&items[0]).unwrap();
    assert_eq!(bytes["tool_name"], "generate_image");
}

#[test]
fn legacy_tool_replay_is_bounded_but_complete_cards_are_not_truncated() {
    let ordinary = wisp_llm::Message::tool(
        "call-shell",
        "shell",
        "x".repeat(UI_TOOL_RESULT_MAX_CHARS + 500),
    );
    let completion_body = "y".repeat(UI_TOOL_RESULT_MAX_CHARS + 500);
    let completion = wisp_llm::Message::tool(
        "call-completion",
        "attempt_completion",
        completion_body.clone(),
    );

    let items = messages_to_items(&[ordinary, completion]);

    assert_eq!(items[0].text.chars().count(), UI_TOOL_RESULT_MAX_CHARS);
    assert!(items[0].text.ends_with("… output truncated …"));
    assert_eq!(items[1].role, "assistant");
    assert_eq!(items[1].text, completion_body);
}

#[test]
fn reloaded_propose_plan_result_rebuilds_the_plan_card() {
    let plan = wisp_llm::Message::tool(
        "call-plan",
        wisp_tools::plan::PROPOSE_PLAN,
        r#"{"v":1,"source":"native","entries":[{"content":"Read the loader","status":"pending","priority":"high"}]}"#,
    );

    let items = messages_to_items(&[plan]);

    assert_eq!(items.len(), 1);
    // "plan" is what LoadedItem::into_chat turns back into a plan card; a
    // generic tool row here would render the raw JSON instead.
    assert_eq!(items[0].role, "plan");
    assert!(items[0].text.contains("\"source\":\"native\""));
}

#[test]
fn reloaded_ask_user_result_rebuilds_the_question_card() {
    let question = wisp_llm::Message::tool(
        "call-ask",
        wisp_tools::ask_user::ASK_USER,
        r#"{"v":1,"source":"native","question":"Which aligner?","options":[{"label":"STAR","description":""}],"allow_freeform":true}"#,
    );

    let items = messages_to_items(&[question]);

    assert_eq!(items.len(), 1);
    // "question" is what LoadedItem::into_chat turns back into a question
    // card; a generic tool row here would render the raw JSON instead.
    assert_eq!(items[0].role, "question");
    assert!(items[0].text.contains("Which aligner?"));
}

#[test]
fn reloaded_background_completion_keeps_terminal_status() {
    let mut completion = wisp_llm::Message::user(
        r#"{"type":"delegated_batch_completion","result":{"status":"cancelled"}}"#,
    );
    completion.tool_name = Some(wisp_store::AGENT_WORKFLOW_COMPLETION_TOOL.into());

    let items = messages_to_items(&[completion]);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].role, "tool");
    assert_eq!(items[0].tool_name.as_deref(), Some("delegate_tasks"));
    assert_eq!(items[0].ok, Some(false));
    assert_eq!(items[0].kind.as_deref(), Some("background_completion"));
}

#[test]
fn context_view_keeps_system_and_checkpoint_rows() {
    let items = messages_to_context_view_items(&[
        wisp_llm::Message::system("sys"),
        wisp_llm::Message::user("[context summary checkpoint]\n\nfolded"),
        wisp_llm::Message::user("keep"),
        wisp_llm::Message::assistant("answer"),
    ]);
    assert_eq!(
        items
            .iter()
            .map(|item| item.role.as_str())
            .collect::<Vec<_>>(),
        ["system", "checkpoint", "user", "assistant"]
    );
    assert_eq!(items[0].kind.as_deref(), Some("system"));
    assert_eq!(items[1].kind.as_deref(), Some("checkpoint"));
}

#[test]
fn context_view_does_not_promote_tombstoned_completions_to_assistant() {
    let tombstone = "[compacted; full content archived at wisp-history:abc — retrieve only narrow ranges with read/grep; do not load the whole archive back into context]";
    let items = messages_to_context_view_items(&[
        wisp_llm::Message::system("sys"),
        wisp_llm::Message::user("plan the preprint"),
        wisp_llm::Message::assistant("outline"),
        wisp_llm::Message::tool("call-1", "attempt_completion", tombstone),
        wisp_llm::Message::user("later"),
        wisp_llm::Message::tool("call-2", "read", tombstone),
        wisp_llm::Message::assistant("tail"),
    ]);
    assert_eq!(
        items
            .iter()
            .map(|item| (
                item.role.as_str(),
                item.kind.as_deref(),
                item.tool_name.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            ("system", Some("system"), None),
            ("user", None, None),
            ("assistant", None, None),
            ("tool", Some("tombstone"), Some("attempt_completion")),
            ("user", None, None),
            ("tool", Some("tombstone"), Some("read")),
            ("assistant", None, None),
        ]
    );
    assert!(items
        .iter()
        .all(|item| item.role != "assistant" || item.text != tombstone));
    let transcript = messages_to_items(&[wisp_llm::Message::tool(
        "call-1",
        "attempt_completion",
        tombstone,
    )]);
    assert_eq!(transcript.len(), 1);
    assert_eq!(transcript[0].role, "assistant");
    assert_eq!(transcript[0].text, tombstone);
}

#[test]
fn ssh_artifact_uri_maps_to_execution_context_and_remote_path() {
    assert_eq!(
        parse_ssh_artifact_uri("ssh://CPU/home/xzg/results.tar.gz"),
        Some(("ssh:CPU".into(), "/home/xzg/results.tar.gz".into()))
    );
    assert_eq!(
        parse_ssh_artifact_uri("ssh://CPU/~/results.tar.gz"),
        Some(("ssh:CPU".into(), "~/results.tar.gz".into()))
    );
    assert_eq!(parse_ssh_artifact_uri("ssh://CPU"), None);
}

#[test]
fn persisted_ui_events_keep_live_step_order_and_boundaries() {
    let frame_id = "f".to_string();
    let events = vec![
        AgentEvent::User {
            frame_id: frame_id.clone(),
            text: "question".into(),
            queue_id: None,
        },
        AgentEvent::MessageBoundary {
            frame_id: frame_id.clone(),
            seq: 1,
        },
        AgentEvent::Text {
            frame_id: frame_id.clone(),
            delta: "I will check.".into(),
        },
        AgentEvent::Reasoning {
            frame_id: frame_id.clone(),
            delta: "thinking".into(),
        },
        AgentEvent::ToolCall {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            preview: "pwd".into(),
        },
        AgentEvent::MessageBoundary {
            frame_id: frame_id.clone(),
            seq: 2,
        },
        AgentEvent::ToolResult {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            ok: true,
            content: "/tmp".into(),
            duration_ms: 12,
        },
        AgentEvent::MessageBoundary { frame_id, seq: 3 },
    ];

    let (items, boundaries) = events_to_items(&events);
    assert_eq!(
        items
            .iter()
            .map(|item| item.role.as_str())
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "reasoning", "tool"]
    );
    assert_eq!(items[3].text, "/tmp");
    assert_eq!(boundaries.get(&2), Some(&4));
}

#[test]
fn interleaved_reply_keeps_one_markdown_answer_per_message_live_and_on_replay() {
    let text = |delta: &str| AgentEvent::Text {
        frame_id: "f".into(),
        delta: delta.into(),
    };
    let thought = |delta: &str| AgentEvent::Reasoning {
        frame_id: "f".into(),
        delta: delta.into(),
    };
    let boundary = |seq| AgentEvent::MessageBoundary {
        frame_id: "f".into(),
        seq,
    };
    let events = [
        thought("核对"),
        text("理解**基本"),
        thought("证据"),
        text("正确"),
        thought("。"),
        text("**。"),
        boundary(1),
        text("第二"),
        thought("分析"),
        text("条"),
        boundary(2),
    ];
    let (rows, boundaries) = events_to_items(&events);
    assert_eq!(
        rows.iter()
            .map(|r| (r.role.as_str(), r.text.as_str()))
            .collect::<Vec<_>>(),
        [
            ("reasoning", "核对证据。"),
            ("assistant", "理解**基本正确**。"),
            ("reasoning", "分析"),
            ("assistant", "第二条")
        ]
    );
    assert_eq!((boundaries[&1], boundaries[&2]), (2, 4));

    // Exercise the same native-to-WebView wire payload used during streaming.
    let mut stream = wisp_dto::ReplyStream::default();
    let mut placements = Vec::new();
    for event in &events {
        let payload = super::LiveAgentEvent {
            event,
            continuation: super::text_continuation(&mut stream, event),
        };
        let wire = serde_json::to_value(payload).unwrap();
        if let wisp_dto::AgentEvent::Text { continuation, .. } =
            serde_json::from_value(wire).unwrap()
        {
            placements.push(continuation);
        }
    }
    use wisp_dto::TextContinuation::{AfterReasoning, First};
    assert_eq!(
        placements,
        [
            First,
            AfterReasoning {
                has_leading_reasoning: true
            },
            AfterReasoning {
                has_leading_reasoning: true
            },
            First,
            AfterReasoning {
                has_leading_reasoning: false
            }
        ]
    );
}

#[test]
fn stream_recovery_replay_drops_only_the_failed_attempts_draft() {
    let frame_id = "f".to_string();
    let recovery = |phase: &str, text: usize, reasoning: usize| AgentEvent::StreamRecovery {
        frame_id: frame_id.clone(),
        phase: phase.into(),
        cause: "stream".into(),
        attempt: 1,
        max_attempts: 5,
        retry_in_ms: 1_000,
        error: "stream ended without completion".into(),
        discarded_text_bytes: text as u64,
        discarded_reasoning_bytes: reasoning as u64,
    };
    let text = |delta: &str| AgentEvent::Text {
        frame_id: frame_id.clone(),
        delta: delta.into(),
    };
    let reasoning = |delta: &str| AgentEvent::Reasoning {
        frame_id: frame_id.clone(),
        delta: delta.into(),
    };
    let events = vec![
        AgentEvent::User {
            frame_id: frame_id.clone(),
            text: "go".into(),
            queue_id: None,
        },
        // A completed round: text, then a tool call and its result.
        text("Let me check."),
        AgentEvent::MessageBoundary {
            frame_id: frame_id.clone(),
            seq: 1,
        },
        AgentEvent::ToolCall {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            preview: "pwd".into(),
        },
        AgentEvent::ToolResult {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            ok: true,
            content: "/tmp".into(),
            duration_ms: 1,
        },
        // The next request streams reasoning and part of an answer, then the
        // connection drops and the loop reconnects.
        reasoning("deciding"),
        text("The partial ans"),
        recovery("waiting", "The partial ans".len(), "deciding".len()),
        recovery("reconnecting", 0, 0),
        text("The full answer."),
        recovery("recovered", 0, 0),
        AgentEvent::Done {
            frame_id: frame_id.clone(),
            stop_reason: None,
            effective_max_iter: None,
        },
    ];

    let (items, _) = events_to_items(&events);
    assert_eq!(
        items
            .iter()
            .map(|item| (item.role.as_str(), item.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("user", "go"),
            ("assistant", "Let me check."),
            ("tool", "/tmp"),
            ("assistant", "The full answer."),
        ]
    );

    // A retry after a committed message must keep the earlier answer and its boundary.
    let events = vec![
        text("Done part. "),
        AgentEvent::MessageBoundary {
            frame_id: frame_id.clone(),
            seq: 1,
        },
        text("half"),
        recovery("waiting", "half".len(), 0),
        text("whole"),
    ];
    let (items, _) = events_to_items(&events);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].text, "Done part. ");
    assert_eq!(items[1].text, "whole");

    // Counts larger than the trailing stream rows stop at the first
    // non-stream row instead of eating a tool result. (A result only fills
    // the row its call created, so the call comes first.)
    let events = vec![
        AgentEvent::ToolCall {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            preview: "pwd".into(),
        },
        AgentEvent::ToolResult {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            ok: true,
            content: "/tmp".into(),
            duration_ms: 1,
        },
        text("abc"),
        recovery("waiting", 99, 99),
    ];
    let (items, _) = events_to_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].role, "tool");
}

#[test]
fn persisted_stdout_replay_folds_progress_and_stays_bounded() {
    let frame_id = "f".to_string();
    let events = vec![
        AgentEvent::ToolCall {
            frame_id: frame_id.clone(),
            name: "shell".into(),
            preview: "run".into(),
        },
        AgentEvent::Stdout {
            frame_id: frame_id.clone(),
            chunk: "10%\r90%\n".into(),
        },
        AgentEvent::Stdout {
            frame_id,
            chunk: "x".repeat(UI_STREAM_OUTPUT_MAX_BYTES + 1_000),
        },
    ];

    let (items, _) = events_to_items(&events);
    assert_eq!(items.len(), 1);
    assert!(items[0].text.len() <= UI_STREAM_OUTPUT_MAX_BYTES);
    assert!(!items[0].text.contains("10%"));
    assert!(items[0].text.ends_with('x'));
}

#[test]
fn persisted_file_changes_restore_structured_artifact_evidence() {
    let event = AgentEvent::FileChanged {
        frame_id: "f".into(),
        path: "results/new.csv".into(),
    };
    assert!(should_persist_ui_event(&event));

    let (items, _) = events_to_items(&[event]);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].role, "file_changed");
    assert_eq!(items[0].text, "results/new.csv");
    assert!(items[0].tool_name.is_none());
}

#[test]
fn provenance_for_execution_tools_becomes_file_change_evidence_without_direct_tool_duplicates() {
    let mut record = wisp_core::ProvenanceRecord {
        tool: "python".into(),
        files_written: vec!["results/new.csv".into()],
        ..Default::default()
    };
    assert_eq!(provenance_ui_file_changes(&record), ["results/new.csv"]);

    record.tool = "write".into();
    assert!(provenance_ui_file_changes(&record).is_empty());
}

#[test]
fn persisted_stdout_budget_caps_each_tool_and_resets_at_boundaries() {
    let mut bytes = 0usize;
    let first = limit_persisted_ui_event(
        AgentEvent::Stdout {
            frame_id: "f".into(),
            chunk: "a".repeat(UI_STREAM_OUTPUT_MAX_BYTES - 2),
        },
        &mut bytes,
    )
    .unwrap();
    assert!(matches!(first, AgentEvent::Stdout { .. }));
    let clipped = limit_persisted_ui_event(
        AgentEvent::Stdout {
            frame_id: "f".into(),
            chunk: "界界".into(),
        },
        &mut bytes,
    );
    assert!(
        clipped.is_none(),
        "a partial UTF-8 scalar must not be saved"
    );
    assert_eq!(bytes, UI_STREAM_OUTPUT_MAX_BYTES - 2);
    assert!(limit_persisted_ui_event(
        AgentEvent::ToolResult {
            frame_id: "f".into(),
            name: "shell".into(),
            ok: true,
            content: "done".into(),
            duration_ms: 1,
        },
        &mut bytes,
    )
    .is_some());
    assert_eq!(bytes, 0);
    assert!(limit_persisted_ui_event(
        AgentEvent::Stdout {
            frame_id: "f".into(),
            chunk: "next".into(),
        },
        &mut bytes,
    )
    .is_some());
    assert_eq!(bytes, 4);
}

#[test]
fn persisted_ui_events_restore_native_plan_and_question_cards() {
    let frame_id = "f".to_string();
    let events = vec![
        AgentEvent::ToolCall {
            frame_id: frame_id.clone(),
            name: wisp_tools::plan::PROPOSE_PLAN.into(),
            preview: "1 steps".into(),
        },
        AgentEvent::ToolResult {
            frame_id: frame_id.clone(),
            name: wisp_tools::plan::PROPOSE_PLAN.into(),
            ok: true,
            content: r#"{"v":1,"source":"native","entries":[{"content":"Fix replay","status":"pending","priority":"high"}]}"#.into(),
            duration_ms: 1,
        },
        AgentEvent::ToolCall {
            frame_id: frame_id.clone(),
            name: wisp_tools::ask_user::ASK_USER.into(),
            preview: "Which option?".into(),
        },
        AgentEvent::ToolResult {
            frame_id,
            name: wisp_tools::ask_user::ASK_USER.into(),
            ok: true,
            content: r#"{"v":1,"source":"native","question":"Which option?","options":[]}"#.into(),
            duration_ms: 1,
        },
    ];

    let (items, _) = events_to_items(&events);
    assert_eq!(
        items
            .iter()
            .map(|item| item.role.as_str())
            .collect::<Vec<_>>(),
        vec!["plan", "question"]
    );
    assert!(items[0].text.contains("Fix replay"));
    assert!(items[1].text.contains("Which option?"));
    assert!(items.iter().all(|item| item.tool_name.is_none()));
}

#[test]
fn persisted_usage_folds_per_turn_and_floats_to_tail() {
    let frame_id = "f".to_string();
    let usage = |round, input, output, cached| AgentEvent::Usage {
        frame_id: frame_id.clone(),
        round,
        model: "model".into(),
        created_at: 1,
        input,
        output,
        reasoning: 0,
        cached,
        ctx_tokens: input as usize,
        max_context: 1_000,
        context_usage: wisp_core::ContextUsage {
            conversation: input as usize,
            ..wisp_core::ContextUsage::default()
        },
    };
    let events = vec![
        AgentEvent::User {
            frame_id: frame_id.clone(),
            text: "q1".into(),
            queue_id: None,
        },
        AgentEvent::Text {
            frame_id: frame_id.clone(),
            delta: "a1".into(),
        },
        usage(1, 100, 10, 80), // round 1
        usage(2, 200, 20, 0),  // round 2, same turn
        AgentEvent::User {
            frame_id: frame_id.clone(),
            text: "q2".into(),
            queue_id: None,
        },
        AgentEvent::Text {
            frame_id: frame_id.clone(),
            delta: "a2".into(),
        },
        usage(1, 50, 5, 0),
    ];

    let (items, _) = events_to_items(&events);
    assert_eq!(
        items
            .iter()
            .map(|item| item.role.as_str())
            .collect::<Vec<_>>(),
        // one usage row per turn, each at its turn's tail
        vec!["user", "assistant", "usage", "user", "assistant", "usage"]
    );
    let first: serde_json::Value = serde_json::from_str(&items[2].text).unwrap();
    assert_eq!(first["input"], 300); // 100 + 200 folded
    assert_eq!(first["output"], 30);
    assert_eq!(first["cached"], 80);
    assert_eq!(first["ctx_tokens"], 200); // latest round snapshot, not a sum
    assert_eq!(first["max_context"], 1_000);
    assert_eq!(first["context_usage"]["conversation"], 200);
    let second: serde_json::Value = serde_json::from_str(&items[5].text).unwrap();
    assert_eq!(second["input"], 50);
}

#[test]
fn persisted_ui_events_ignore_ephemeral_reviewer_handoffs() {
    let frame_id = "f".to_string();
    let events = vec![
        AgentEvent::ReviewStarted {
            frame_id: frame_id.clone(),
        },
        AgentEvent::CorrectionStarted {
            frame_id: frame_id.clone(),
            model: "main-model".into(),
        },
        AgentEvent::FollowUps {
            frame_id: frame_id.clone(),
            questions: vec!["One?".into()],
        },
        AgentEvent::HookFailed {
            frame_id,
            hook: "memory_proposal".into(),
            message: "failed".into(),
        },
    ];

    // AfterTurn hook results are live-only, like the invoke results they replaced.
    assert!(events
        .iter()
        .skip(2)
        .all(|event| !should_persist_ui_event(event)));
    let (items, _) = events_to_items(&events);
    assert!(items.is_empty());
}

#[test]
fn persisted_ui_events_restore_context_compaction_flags() {
    let event = AgentEvent::Compaction {
        frame_id: "f".into(),
        before: 812_000,
        after: 236_000,
        strategy: "auto".into(),
        epoch: None,
    };
    assert!(should_persist_ui_event(&event));
    let events = vec![event];

    let (items, _) = events_to_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].role, "compaction");
    let payload: serde_json::Value = serde_json::from_str(&items[0].text).unwrap();
    assert_eq!(payload["before"], 812_000);
    assert_eq!(payload["after"], 236_000);
    assert_eq!(payload["strategy"], "auto");
    assert!(payload["epoch"].is_null());

    let (linked, _) = events_to_items(&[AgentEvent::Compaction {
        frame_id: "f".into(),
        before: 100,
        after: 40,
        strategy: "manual".into(),
        epoch: Some(2),
    }]);
    let linked_payload: serde_json::Value = serde_json::from_str(&linked[0].text).unwrap();
    assert_eq!(linked_payload["epoch"], 2);
}

#[test]
fn persisted_compaction_updates_floated_usage_without_changing_billing() {
    let usage = |tokens| AgentEvent::Usage {
        frame_id: "f".into(),
        round: 1,
        model: "m".into(),
        created_at: 1,
        input: 5_350_300,
        output: 1500,
        reasoning: 0,
        cached: 0,
        ctx_tokens: tokens,
        max_context: 1_048_576,
        context_usage: wisp_core::ContextUsage {
            conversation: tokens,
            ..Default::default()
        },
    };
    let mut events = vec![
        usage(752_000),
        AgentEvent::Compaction {
            frame_id: "f".into(),
            before: 569_400,
            after: 245_500,
            strategy: "manual".into(),
            epoch: Some(1),
        },
    ];
    let (rows, _) = events_to_items(&events);
    let snapshot: serde_json::Value = serde_json::from_str(&rows.last().unwrap().text).unwrap();
    assert_eq!(snapshot["ctx_tokens"], 245_500);
    assert_eq!(snapshot["context_usage"]["conversation"], 245_500);
    assert_eq!(snapshot["input"], 5_350_300);
    assert_eq!(snapshot["output"], 1500);
    events.push(usage(260_000));
    let (rows, _) = events_to_items(&events);
    let snapshot: serde_json::Value = serde_json::from_str(&rows.last().unwrap().text).unwrap();
    assert_eq!(snapshot["ctx_tokens"], 260_000);
    events.truncate(2);
    events.push(AgentEvent::CompactionUndone {
        frame_id: "f".into(),
        epoch: 1,
    });
    let (rows, _) = events_to_items(&events);
    let snapshot: serde_json::Value = serde_json::from_str(&rows.last().unwrap().text).unwrap();
    assert_eq!(snapshot["ctx_tokens"], 569_400);
    assert_eq!(snapshot["input"], 5_350_300);
    // Automatic flags have no epoch until the turn is persisted; two flags
    // in a turn still undo back to the first pre-compaction context.
    if let AgentEvent::Compaction { epoch, .. } = &mut events[1] {
        *epoch = None;
    }
    events.insert(
        2,
        AgentEvent::Compaction {
            frame_id: "f".into(),
            before: 245_500,
            after: 120_000,
            strategy: "auto".into(),
            epoch: None,
        },
    );
    let (rows, _) = events_to_items(&events);
    let snapshot: serde_json::Value = serde_json::from_str(&rows.last().unwrap().text).unwrap();
    assert_eq!(snapshot["ctx_tokens"], 569_400);
}

#[test]
fn mcp_app_presentations_are_persisted_for_session_restore() {
    let presentation = AgentEvent::ToolPresentation {
        frame_id: "f".into(),
        presentation_id: "presentation-1".into(),
        presentation_kind: "mcp_app".into(),
        payload: serde_json::json!({"resource": {"uri": "ui://motif/workbench.html"}}),
    };
    assert!(should_persist_ui_event(&presentation));
    assert!(!should_persist_ui_event(&AgentEvent::Diff {
        frame_id: "f".into(),
        path: "temporary.txt".into(),
    }));
}

#[test]
fn mcp_app_context_updates_are_persisted_but_not_embedded_in_chat_items() {
    let event = AgentEvent::AppContextUpdate {
        frame_id: "frame-1".into(),
        context_id: "mcp-app:session-1:ui://motif/workbench.html".into(),
        instance_id: "mcp-app:session-1:ui://motif/workbench.html".into(),
        app_name: "Motif".into(),
        update_mode: "replace".into(),
        state: "active".into(),
        summary: "Active record: pET-28a(+)".into(),
        structured_preview: Some(r#"{"recordId":"pet-28a"}"#.into()),
    };
    assert!(should_persist_ui_event(&event));
    let (items, _) = events_to_items(&[event]);
    assert!(items.is_empty());
}

#[test]
fn terminal_turn_events_are_persisted_for_diagnostics() {
    assert!(should_persist_ui_event(&AgentEvent::Done {
        frame_id: "f".into(),
        stop_reason: None,
        effective_max_iter: None,
    }));
    assert!(should_persist_ui_event(&AgentEvent::Error {
        frame_id: "f".into(),
        message: "api: 524 gateway timeout".into(),
        effective_max_iter: None,
    }));

    let raw = vec![
        serde_json::to_string(&AgentEvent::Text {
            frame_id: "f".into(),
            delta: "partial".into(),
        })
        .unwrap(),
        serde_json::to_string(&AgentEvent::Error {
            frame_id: "f".into(),
            message: "api: 524 gateway timeout".into(),
            effective_max_iter: None,
        })
        .unwrap(),
    ];
    let terminal = super::terminal_ui_events(&raw);
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0]["kind"], "Error");
    assert_eq!(terminal[0]["message"], "api: 524 gateway timeout");

    let terminal = super::terminal_ui_events(&[serde_json::to_string(&AgentEvent::Done {
        frame_id: "f".into(),
        stop_reason: Some("max_iterations".into()),
        effective_max_iter: Some(20),
    })
    .unwrap()]);
    assert_eq!(terminal[0]["stop_reason"], "max_iterations");
    assert_eq!(terminal[0]["effective_max_iter"], 20);

    let events = vec![AgentEvent::Error {
        frame_id: "f".into(),
        message: "api: 524 gateway timeout".into(),
        effective_max_iter: None,
    }];
    let (items, _) = events_to_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].role, "assistant");
    assert_eq!(items[0].text, "Error: api: 524 gateway timeout");
}

#[tokio::test]
async fn busy_agent_invalidation_survives_until_the_next_lock_owner() {
    let runtime = SessionRuntime::new();
    let mut busy = runtime.agent.lock().await;

    runtime.invalidate_cached_agent();
    assert!(runtime.discard_stale_agent(&mut busy));
    assert!(!runtime.discard_stale_agent(&mut busy));

    // A second invalidation after the first was consumed must create a new
    // generation instead of being erased by the earlier lock owner.
    runtime.invalidate_cached_agent();
    assert!(runtime.discard_stale_agent(&mut busy));
}

#[test]
fn pending_ui_event_merge_stays_bounded() {
    let frame_id = "f".to_string();
    let mut pending = Some(AgentEvent::Text {
        frame_id: frame_id.clone(),
        delta: "a".repeat(MAX_PENDING_UI_EVENT_BYTES - 1),
    });
    assert!(merge_pending_ui_event(
        &mut pending,
        AgentEvent::Text {
            frame_id: frame_id.clone(),
            delta: "b".into(),
        }
    )
    .is_none());
    let flushed = merge_pending_ui_event(
        &mut pending,
        AgentEvent::Text {
            frame_id,
            delta: "c".into(),
        },
    )
    .unwrap();
    assert!(
        matches!(flushed, AgentEvent::Text { delta, .. } if delta.len() == MAX_PENDING_UI_EVENT_BYTES)
    );
    assert!(matches!(pending, Some(AgentEvent::Text { ref delta, .. }) if delta == "c"));
}

#[tokio::test]
async fn live_agent_events_merge_deltas_and_preserve_order() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let emitted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = emitted.clone();
    let handle = tokio::spawn(coalesce_live_agent_events(
        rx,
        std::time::Duration::from_millis(5),
        move |event| sink.lock().unwrap().push(event),
    ));

    let frame_id = "f".to_string();
    for delta in ["a", "b", "c"] {
        tx.send(super::SessionUiMessage::Event(AgentEvent::Text {
            frame_id: frame_id.clone(),
            delta: delta.into(),
        }))
        .unwrap();
    }
    tx.send(super::SessionUiMessage::Event(AgentEvent::Stdout {
        frame_id: frame_id.clone(),
        chunk: "out".into(),
    }))
    .unwrap();
    // A non-delta event must flush pending output before itself, keeping
    // the tool boundary behind the stream it terminates.
    tx.send(super::SessionUiMessage::Event(AgentEvent::Done {
        frame_id,
        stop_reason: None,
        effective_max_iter: None,
    }))
    .unwrap();
    drop(tx);
    handle.await.unwrap();

    let emitted = emitted.lock().unwrap();
    assert_eq!(emitted.len(), 3, "token flood must be coalesced");
    assert!(matches!(&emitted[0], AgentEvent::Text { delta, .. } if delta == "abc"));
    assert!(matches!(&emitted[1], AgentEvent::Stdout { chunk, .. } if chunk == "out"));
    assert!(matches!(&emitted[2], AgentEvent::Done { .. }));
}

#[tokio::test]
async fn ui_events_are_persisted_before_the_turn_ends() {
    let base = std::env::temp_dir().join(format!("wisp_ui_flush_{}", uuid::Uuid::new_v4()));
    let store = wisp_store::Store::open(&base.join("wisp.sqlite"))
        .await
        .unwrap();
    store
        .create_project("p", "Project", &base.to_string_lossy())
        .await
        .unwrap();
    store
        .create_frame("f", "p", "OPERON", "model")
        .await
        .unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = tokio::spawn(persist_ui_events(
        store.clone(),
        "f".into(),
        1,
        rx,
        std::time::Duration::from_millis(5),
    ));
    tx.send(super::SessionUiMessage::Event(AgentEvent::Text {
        frame_id: "f".into(),
        delta: "still running".into(),
    }))
    .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if !store.load_session_ui_events("f").await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!handle.is_finished());
    drop(tx);
    handle.await.unwrap();
    let _ = std::fs::remove_dir_all(base);
}

fn boundary_event(seq: i64) -> AgentEvent {
    AgentEvent::MessageBoundary {
        frame_id: "f".into(),
        seq,
    }
}

fn boundary_json(seq: i64) -> String {
    serde_json::to_string(&boundary_event(seq)).unwrap()
}

/// Drive `drain_ui_events` with a writer that records every batch it is
/// handed, failing the batches whose first seq is listed in `fail_first_seqs`
/// once each.
fn spawn_recording_drain(
    rx: tokio::sync::mpsc::UnboundedReceiver<super::SessionUiMessage>,
    flush_interval: std::time::Duration,
    max_batch: usize,
    fail_first_seqs: Vec<i64>,
) -> (
    tokio::task::JoinHandle<()>,
    Arc<std::sync::Mutex<Vec<(i64, Vec<String>, bool)>>>,
) {
    let batches = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = batches.clone();
    let failures = Arc::new(std::sync::Mutex::new(fail_first_seqs));
    let handle = tokio::spawn(drain_ui_events(
        1,
        rx,
        flush_interval,
        max_batch,
        move |first_seq, events| {
            let sink = sink.clone();
            let failures = failures.clone();
            async move {
                let fail = {
                    let mut failures = failures.lock().unwrap();
                    match failures.iter().position(|seq| *seq == first_seq) {
                        Some(index) => {
                            failures.remove(index);
                            true
                        }
                        None => false,
                    }
                };
                sink.lock().unwrap().push((first_seq, events, !fail));
                if fail {
                    anyhow::bail!("database is locked");
                }
                Ok(())
            }
        },
    ));
    (handle, batches)
}

async fn flush_drain(tx: &tokio::sync::mpsc::UnboundedSender<super::SessionUiMessage>) {
    let (done, flushed) = tokio::sync::oneshot::channel();
    tx.send(super::SessionUiMessage::Flush(done)).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), flushed)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn saved_ui_events_commit_in_batches_bounded_by_count() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (handle, batches) =
        spawn_recording_drain(rx, std::time::Duration::from_secs(3600), 4, Vec::new());
    for seq in 1..=10 {
        tx.send(super::SessionUiMessage::Event(boundary_event(seq)))
            .unwrap();
    }
    flush_drain(&tx).await;
    drop(tx);
    handle.await.unwrap();

    let batches = batches.lock().unwrap();
    // Ten rows cost three commits: two full batches as the count bound trips
    // and the remainder on the flush. The newest event always waits in
    // `pending` for a possible merge, so a full batch closes one event late.
    assert_eq!(
        batches
            .iter()
            .map(|(first_seq, events, ok)| (*first_seq, events.len(), *ok))
            .collect::<Vec<_>>(),
        vec![(1, 4, true), (5, 4, true), (9, 2, true)]
    );
    let mut expected_seq = 1;
    for (first_seq, events, _) in batches.iter() {
        assert_eq!(*first_seq, expected_seq, "seq must be contiguous");
        for (offset, json) in events.iter().enumerate() {
            assert_eq!(*json, boundary_json(expected_seq + offset as i64));
        }
        expected_seq += events.len() as i64;
    }
}

#[tokio::test]
async fn saved_ui_event_batch_failure_keeps_seq_for_later_rows() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (handle, batches) =
        spawn_recording_drain(rx, std::time::Duration::from_secs(3600), 4, vec![1]);
    for seq in 1..=5 {
        tx.send(super::SessionUiMessage::Event(boundary_event(seq)))
            .unwrap();
    }
    flush_drain(&tx).await;
    drop(tx);
    handle.await.unwrap();

    let batches = batches.lock().unwrap();
    // The failed transaction wrote nothing, so the next batch starts at the
    // same seq instead of leaving a hole behind the rows that were lost.
    assert_eq!(
        batches
            .iter()
            .map(|(first_seq, events, ok)| (*first_seq, events.len(), *ok))
            .collect::<Vec<_>>(),
        vec![(1, 4, false), (1, 1, true)]
    );
    assert_eq!(batches[1].1, vec![boundary_json(5)]);
}

#[tokio::test(start_paused = true)]
async fn saved_ui_events_commit_on_the_flush_interval() {
    let interval = std::time::Duration::from_millis(250);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(super::SessionUiMessage::Event(boundary_event(1)))
        .unwrap();
    tx.send(super::SessionUiMessage::Event(boundary_event(2)))
        .unwrap();
    let (handle, batches) = spawn_recording_drain(rx, interval, 1000, Vec::new());
    // Nothing is written until the tick: below the count bound, a slow stream
    // still becomes durable after one interval, as one commit.
    tokio::task::yield_now().await;
    assert!(batches.lock().unwrap().is_empty());
    tokio::time::sleep(interval * 2).await;
    assert_eq!(
        batches
            .lock()
            .unwrap()
            .iter()
            .map(|(first_seq, events, _)| (*first_seq, events.clone()))
            .collect::<Vec<_>>(),
        vec![(1, vec![boundary_json(1), boundary_json(2)])]
    );
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn streamed_ui_events_reach_the_store_through_the_batch_path() {
    let base = std::env::temp_dir().join(format!("wisp_ui_batch_{}", uuid::Uuid::new_v4()));
    let store = wisp_store::Store::open(&base.join("wisp.sqlite"))
        .await
        .unwrap();
    store
        .create_project("p", "Project", &base.to_string_lossy())
        .await
        .unwrap();
    store
        .create_frame("f", "p", "OPERON", "model")
        .await
        .unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = tokio::spawn(persist_ui_events(
        store.clone(),
        "f".into(),
        1,
        rx,
        std::time::Duration::from_secs(3600),
    ));
    // More rows than two full batches: each boundary is followed by two
    // deltas that merge into one row, so 300 boundaries persist as 600 rows.
    let mut expected = Vec::new();
    for seq in 1..=300 {
        tx.send(super::SessionUiMessage::Event(boundary_event(seq)))
            .unwrap();
        expected.push(boundary_json(seq));
        for delta in ["a", "b"] {
            tx.send(super::SessionUiMessage::Event(AgentEvent::Text {
                frame_id: "f".into(),
                delta: delta.into(),
            }))
            .unwrap();
        }
        expected.push(
            serde_json::to_string(&AgentEvent::Text {
                frame_id: "f".into(),
                delta: "ab".into(),
            })
            .unwrap(),
        );
    }
    assert!(expected.len() > 2 * UI_EVENT_BATCH_MAX_EVENTS);
    flush_drain(&tx).await;
    assert_eq!(store.load_session_ui_events("f").await.unwrap(), expected);
    let timed = store.load_session_ui_events_timed("f").await.unwrap();
    assert_eq!(
        timed.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (1..=expected.len() as i64).collect::<Vec<_>>()
    );
    // Every row of a batch carries the batch's commit stamp, so the rows can
    // show at most one stamp per commit: four full batches plus the flush.
    let stamps: HashSet<i64> = timed
        .iter()
        .map(|event| event.created_at.expect("created_at must be stamped"))
        .collect();
    assert!(
        stamps.len() <= expected.len() / UI_EVENT_BATCH_MAX_EVENTS + 1,
        "{} commit stamps for {} rows",
        stamps.len(),
        expected.len()
    );
    assert_eq!(
        store.next_session_ui_event_seq("f").await.unwrap(),
        expected.len() as i64 + 1
    );
    drop(tx);
    handle.await.unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn composer_references_resolve_non_reader_context() {
    let base = std::env::temp_dir().join(format!("wisp_refs_{}", uuid::Uuid::new_v4()));
    let root_a = base.join("alpha");
    let root_b = base.join("beta");
    std::fs::create_dir_all(root_a.join("uploads")).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    std::fs::write(root_a.join("uploads/data.csv"), "x,y\n1,2\n").unwrap();
    let store = wisp_store::Store::open(&base.join("wisp.sqlite"))
        .await
        .unwrap();
    store
        .create_project("a", "Alpha", &root_a.to_string_lossy())
        .await
        .unwrap();
    store
        .create_project("b", "Beta", &root_b.to_string_lossy())
        .await
        .unwrap();
    store
        .create_frame("target", "a", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("target", 1, &wisp_llm::Message::user("current"))
        .await
        .unwrap();
    store
        .create_frame("source", "b", "OPERON", "m")
        .await
        .unwrap();
    store
        .append_message("source", 1, &wisp_llm::Message::user("prior result"))
        .await
        .unwrap();
    store
        .save_artifact(
            "artifact",
            "a",
            "target",
            "data.csv",
            "text/csv",
            &root_a.join("uploads/data.csv").to_string_lossy(),
        )
        .await
        .unwrap();
    let skill_dir = base.join("skills/test");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: test-skill\ndescription: test\n---\nUse the test workflow.",
    )
    .unwrap();
    let skills = wisp_skills::SkillIndex::load(&[base.join("skills")]);
    store
        .upsert_execution_context(&wisp_store::ExecutionContext::new("ssh:gpu", "GPU").unwrap())
        .await
        .unwrap();
    let refs = vec![
        ComposerReferenceArg::Artifact {
            id: "artifact".into(),
        },
        ComposerReferenceArg::Session {
            id: "source".into(),
        },
        ComposerReferenceArg::Skill {
            name: "test-skill".into(),
        },
        ComposerReferenceArg::Workflow {
            id: "roundtable".into(),
        },
        ComposerReferenceArg::Context {
            id: "ssh:gpu".into(),
        },
        ComposerReferenceArg::Runtime {
            context_id: "ssh:gpu".into(),
            language: "r".into(),
        },
    ];
    let injected = resolve_composer_references(&store, &refs, "target", &root_a, &skills)
        .await
        .unwrap()
        .join("\n");
    assert!(injected.contains("data.csv"));
    assert!(!injected.contains("prior result"));
    assert!(injected.contains("Use the test workflow"));
    assert!(injected.contains("selected the reusable Workflow “Roundtable”"));
    assert!(injected.contains("\"chair_synthesis\""));
    assert!(injected.contains("GPU (context_id: ssh:gpu, kind: ssh)"));
    assert!(injected.contains("r runtime on GPU (context_id: ssh:gpu)"));
    // As the page beside the conversation sends it.
    let page: ComposerReferenceArg =
        serde_json::from_value(serde_json::json!({ "kind": "publication" })).unwrap();
    let told = resolve_composer_references(&store, &[page], "target", &root_a, &skills)
        .await
        .unwrap()
        .join("\n");
    assert!(told.contains("publication page"));
    assert!(told.contains("no paper yet"));
    assert!(resolve_composer_references(
        &store,
        &[ComposerReferenceArg::Context {
            id: "ssh:missing".into()
        }],
        "target",
        &root_a,
        &skills,
    )
    .await
    .is_err());
    let acp_artifacts = resolve_acp_artifact_references(&store, &refs)
        .await
        .unwrap();
    assert_eq!(acp_artifacts.len(), 1);
    assert_eq!(
        acp_artifacts[0].file_name().and_then(|name| name.to_str()),
        Some("data.csv")
    );
    assert!(acp_artifacts[0].is_file());
    let cancel = AtomicBool::new(false);
    assert!(resolve_reader_references(
        &store,
        &[ComposerReferenceArg::Session {
            id: "target".into()
        }],
        "target",
        "question",
        &cancel,
    )
    .await
    .is_err());
    let empty_project = resolve_reader_references(
        &store,
        &[ComposerReferenceArg::Project { id: "a".into() }],
        "target",
        "question",
        &cancel,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(empty_project.contains("No other saved sessions"));
    assert!(resolve_reader_references(
        &store,
        &[ComposerReferenceArg::Project { id: "b".into() }],
        "target",
        "question",
        &cancel,
    )
    .await
    .is_err());
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn at_mentioning_a_server_turns_it_on_for_the_session() {
    let base = std::env::temp_dir().join(format!("wisp_ctx_on_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let store = wisp_store::Store::open(&base.join("wisp.sqlite"))
        .await
        .unwrap();
    store
        .create_project("p", "P", &base.to_string_lossy())
        .await
        .unwrap();
    store.create_frame("f", "p", "OPERON", "m").await.unwrap();
    store
        .upsert_execution_context(&wisp_store::ExecutionContext::new("local", "Local").unwrap())
        .await
        .unwrap();
    store
        .upsert_execution_context(&wisp_store::ExecutionContext::new("ssh:cpu1", "CPU1").unwrap())
        .await
        .unwrap();
    assert!(store
        .list_session_execution_context_ids("f")
        .await
        .unwrap()
        .is_empty());

    // A runtime reference enables the server it lives on, same as naming the
    // server directly. Local needs no toggle, and a stale id must not error.
    enable_referenced_contexts(
        &store,
        &[
            ComposerReferenceArg::Runtime {
                context_id: "ssh:cpu1".into(),
                language: "r".into(),
            },
            ComposerReferenceArg::Context { id: "local".into() },
            ComposerReferenceArg::Context {
                id: "ssh:gone".into(),
            },
        ],
        "f",
    )
    .await;
    assert_eq!(
        store.list_session_execution_context_ids("f").await.unwrap(),
        vec!["ssh:cpu1".to_string()]
    );

    // The prompt's compute section is rendered from that stored set, so the
    // just-enabled server has to appear in it this same turn.
    let compute = super::ssh_hosts::stored_compute_section(&store, "f")
        .await
        .unwrap();
    assert!(compute.contains("ssh:cpu1"));
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn create_session_frame_snapshots_the_global_default() {
    let base = std::env::temp_dir().join(format!("wisp_session_snap_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let store = wisp_store::Store::open(&base.join("wisp.sqlite"))
        .await
        .unwrap();
    store
        .create_project("p", "P", &base.to_string_lossy())
        .await
        .unwrap();
    store
        .upsert_execution_context(&wisp_store::ExecutionContext::new("ssh:gpu", "GPU").unwrap())
        .await
        .unwrap();
    store
        .set_setting(super::ssh_hosts::DEFAULT_EXECUTION_CONTEXT_KEY, "ssh:gpu")
        .await
        .unwrap();

    let id = super::create_session_frame(&store, "p").await.unwrap();
    assert_eq!(
        super::ssh_hosts::stored_session_default_execution_context(&store, &id).await,
        super::ssh_hosts::SessionDefaultExecutionContext::Remote("ssh:gpu".into())
    );
    assert!(store
        .session_execution_context_enabled(&id, "ssh:gpu")
        .await
        .unwrap());

    store
        .set_setting(super::ssh_hosts::DEFAULT_EXECUTION_CONTEXT_KEY, "")
        .await
        .unwrap();
    let local = super::create_session_frame(&store, "p").await.unwrap();
    assert_eq!(
        super::ssh_hosts::stored_session_default_execution_context(&store, &local).await,
        super::ssh_hosts::SessionDefaultExecutionContext::Local
    );
    assert_eq!(
        super::ssh_hosts::resolved_session_execution_context_id(&store, &id)
            .await
            .as_deref(),
        Some("ssh:gpu")
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn session_runtime_status_labels() {
    let mut running = HashSet::new();
    running.insert("s1".into());
    let awaiting = HashSet::new();
    assert_eq!(
        session_runtime_status("s1", Some("user"), true, &running, &awaiting),
        "running"
    );
    assert_eq!(
        session_runtime_status("s2", Some("assistant"), true, &running, &awaiting),
        "needs_you"
    );
    assert_eq!(
        session_runtime_status("s4", Some("internal"), true, &running, &awaiting),
        "needs_you"
    );
    assert_eq!(
        session_runtime_status("s3", Some("user"), true, &running, &awaiting),
        "complete"
    );
    // A viewed assistant reply no longer needs you — only unseen ones do.
    assert_eq!(
        session_runtime_status("s2", Some("assistant"), false, &running, &awaiting),
        "complete"
    );
    let mut awaiting = HashSet::new();
    awaiting.insert("s1".into());
    assert_eq!(
        session_runtime_status("s1", Some("user"), true, &running, &awaiting),
        "needs_you"
    );
    // Blocked sessions stay flagged even after being viewed.
    assert_eq!(
        session_runtime_status("s1", Some("user"), false, &running, &awaiting),
        "needs_you"
    );
}

#[test]
fn branch_title_uses_the_draft_without_long_labels() {
    assert_eq!(
        branch_title(Some("  follow up analysis  ")).unwrap(),
        "follow up analysis"
    );
    assert_eq!(branch_title(Some("")).is_none(), true);
    assert!(branch_title(Some(&"a".repeat(80))).unwrap().chars().count() <= 64);
}

#[test]
fn user_message_start_points_at_selected_turn() {
    let mut completion = wisp_llm::Message::user("background completion");
    completion.tool_name = Some(wisp_store::AGENT_WORKFLOW_COMPLETION_TOOL.into());
    let msgs = vec![
        wisp_llm::Message::system("sys"),
        wisp_llm::Message::user("first"),
        wisp_llm::Message::assistant("first answer"),
        wisp_llm::Message::tool("call-1", "python", "ok"),
        completion,
        wisp_llm::Message::user("second"),
        wisp_llm::Message::assistant("second answer"),
    ];
    assert_eq!(user_message_start(&msgs, 0), 1);
    assert_eq!(user_message_start(&msgs, 1), 5);
    assert_eq!(user_message_start(&msgs, 9), msgs.len());
}

#[test]
fn transcript_page_reconstructs_legacy_prefix_before_persisted_events() {
    let events = [
        AgentEvent::Text {
            frame_id: "f".into(),
            delta: "new answer".into(),
        },
        AgentEvent::MessageBoundary {
            frame_id: "f".into(),
            seq: 2,
        },
    ];
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: None,
        messages: vec![
            (1, wisp_llm::Message::user("legacy question")),
            (2, wisp_llm::Message::assistant("fallback answer")),
        ],
        branch_merges: vec![],
        reviews: vec![],
        resources: vec![],
        ui_events: events
            .iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect(),
        next_before_seq: None,
        user_offset: 0,
        latest_seq: 2,
    };

    let items = transcript_page_items(&page).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].role, "user");
    assert_eq!(items[0].text, "legacy question");
    assert_eq!(items[1].role, "assistant");
    assert_eq!(items[1].text, "new answer");
}

#[test]
fn persisted_ui_events_from_older_builds_keep_the_transcript() {
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: None,
        messages: vec![(1, wisp_llm::Message::user("hello"))],
        branch_merges: vec![],
        reviews: vec![],
        resources: vec![],
        ui_events: vec![
            r#"{"kind":"User","frame_id":"f","text":"hello"}"#.into(),
            // Pre-duration ToolResult (v0 shape).
            r#"{"kind":"ToolResult","frame_id":"f","name":"python","ok":true,"content":"ok"}"#
                .into(),
            // Usage before reasoning/cached/round became required on read.
            r#"{"kind":"Usage","frame_id":"f","input":10,"output":4,"ctx_tokens":20,"max_context":128000}"#
                .into(),
            // Completely unknown later/corrupt kind must not abort the page.
            r#"{"kind":"FutureKind","frame_id":"f","mystery":true}"#.into(),
            r#"{"kind":"MessageBoundary","frame_id":"f","seq":1}"#.into(),
        ],
        next_before_seq: None,
        user_offset: 0,
        latest_seq: 1,
    };

    let items = transcript_page_items(&page).expect("legacy UI events must not fail load_session");
    assert!(
        items
            .iter()
            .any(|item| item.role == "user" && item.text == "hello"),
        "user turn survived a version skip"
    );
    assert!(
        items.iter().any(|item| item.role == "usage"),
        "old Usage without reasoning/cached must still fold"
    );
}

#[test]
fn compacted_model_prefix_and_checkpoint_never_duplicate_visual_questions() {
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: Some(0),
        messages: vec![(3, wisp_llm::Message::user("question 41"))],
        branch_merges: vec![],
        reviews: vec![],
        resources: vec![],
        ui_events: vec![
            r#"{"kind":"User","frame_id":"f","text":"question 2"}"#.into(),
            r#"{"kind":"MessageBoundary","frame_id":"f","seq":4}"#.into(),
        ],
        next_before_seq: Some(3),
        user_offset: 1,
        latest_seq: 81,
    };
    let items = transcript_page_items(&page).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "question 2");
    let fallback = messages_to_items(&[
        wisp_llm::Message::user("[context summary checkpoint] summary"),
        wisp_llm::Message::user("[compacted; summary]"),
        wisp_llm::Message::user("real question"),
    ]);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].text, "real question");
}

#[test]
fn branch_merge_projection_never_relabels_the_previous_answer() {
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: None,
        messages: vec![
            (1, wisp_llm::Message::user("question")),
            (2, wisp_llm::Message::assistant("original answer")),
            (3, wisp_llm::Message::assistant("branch summary")),
        ],
        branch_merges: vec![wisp_store::SessionBranchMergeCard {
            summary_message_seq: 3,
            branch_session_id: "branch".into(),
            branch_title: "focused work".into(),
            checkpoint_user_index: 0,
            checkpoint_kind: "after_response".into(),
            summary: "branch summary".into(),
        }],
        reviews: vec![],
        resources: vec![],
        ui_events: vec![],
        next_before_seq: None,
        user_offset: 0,
        latest_seq: 3,
    };

    let items = transcript_page_items(&page).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].role, "assistant");
    assert_eq!(items[1].text, "original answer");
}

#[test]
fn a_kept_risk_report_reloads_as_its_own_row_after_its_turn() {
    let report = |id: &str, notes: serde_json::Value| {
        serde_json::json!({
            "kind": "risk", "id": id, "turn_index": 0,
            "summary": "Checked the test against the request.", "notes": notes,
        })
        .to_string()
    };
    let note = serde_json::json!([{
        "step": 1, "anchor": "TOOL:python", "tool_index": 0, "category": "requirement",
        "title": "Unpaired test", "detail": "ttest_ind", "suggestion": "Confirm.",
        "severity": "high",
    }]);
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: None,
        messages: vec![
            (4, wisp_llm::Message::user("paired test please")),
            (5, wisp_llm::Message::assistant("p = 0.03")),
            (6, wisp_llm::Message::user("thanks")),
        ],
        branch_merges: vec![],
        reviews: vec![
            (5, report("risk:f:0", note)),
            // A turn with nothing to point at keeps its record but shows nothing.
            (6, report("risk:f:1", serde_json::json!([]))),
            (6, r#"{"id":"r1","summary":"checked","findings":[]}"#.into()),
        ],
        resources: vec![],
        ui_events: vec![],
        next_before_seq: None,
        user_offset: 0,
        latest_seq: 6,
    };
    let items = transcript_page_items(&page).unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| item.role.as_str())
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "risk", "user", "review"]
    );
    let kept: crate::risk::RiskReport = serde_json::from_str(&items[2].text).unwrap();
    assert_eq!(kept.notes[0].anchor, "TOOL:python");
    assert_eq!(kept.notes[0].tool_index, Some(0));
    assert_eq!(items[2].seq, Some(5));
}

#[test]
fn transcript_rows_bind_to_their_persisted_message_seq() {
    let mut assistant = wisp_llm::Message::assistant("answer");
    assistant.reasoning = Some("thinking".into());
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: None,
        messages: vec![(4, wisp_llm::Message::user("question")), (6, assistant)],
        branch_merges: vec![],
        reviews: vec![],
        resources: vec![],
        ui_events: vec![],
        next_before_seq: None,
        user_offset: 0,
        latest_seq: 6,
    };
    let items = transcript_page_items(&page).unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| (item.role.as_str(), item.seq))
            .collect::<Vec<_>>(),
        vec![
            ("user", Some(4)),
            ("reasoning", Some(6)),
            ("assistant", Some(6))
        ]
    );

    let events = [
        AgentEvent::User {
            frame_id: "f".into(),
            text: "question".into(),
            queue_id: None,
        },
        AgentEvent::MessageBoundary {
            frame_id: "f".into(),
            seq: 4,
        },
        AgentEvent::Text {
            frame_id: "f".into(),
            delta: "answer".into(),
        },
        AgentEvent::MessageBoundary {
            frame_id: "f".into(),
            seq: 6,
        },
        AgentEvent::ToolCall {
            frame_id: "f".into(),
            name: "python".into(),
            preview: "print(1)".into(),
        },
    ];
    let page = wisp_store::SessionTranscriptPage {
        timings: Default::default(),
        event_message_prefix_len: Some(0),
        messages: vec![
            (4, wisp_llm::Message::user("question")),
            (6, wisp_llm::Message::assistant("answer")),
        ],
        branch_merges: vec![],
        reviews: vec![],
        resources: vec![],
        ui_events: events
            .iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect(),
        next_before_seq: None,
        user_offset: 0,
        latest_seq: 6,
    };
    let items = transcript_page_items(&page).unwrap();
    // The live tool call after the last boundary has no saved message yet.
    assert_eq!(
        items
            .iter()
            .map(|item| (item.role.as_str(), item.seq))
            .collect::<Vec<_>>(),
        vec![("user", Some(4)), ("assistant", Some(6)), ("tool", None)]
    );
}

#[test]
fn resource_bindings_cover_messages_rendered_as_assistant_output() {
    assert!(message_uses_resource_bindings(
        &wisp_llm::Message::assistant("answer")
    ));
    let completion = wisp_llm::Message::tool("call-1", "attempt_completion", "result");
    assert!(message_uses_resource_bindings(&completion));
    let ordinary_tool = wisp_llm::Message::tool("call-2", "read_file", "result");
    assert!(!message_uses_resource_bindings(&ordinary_tool));
}

#[test]
fn scope_gates_per_tool_modes() {
    use super::{ApprovalMode, ApprovalPolicy, Scope};
    use std::collections::HashMap;
    use wisp_tools::Approval;

    let policy = |scope: Scope| {
        let mut tools = HashMap::new();
        tools.insert("asker".to_string(), ApprovalMode::Ask);
        tools.insert("blocked".to_string(), ApprovalMode::Deny);
        ApprovalPolicy {
            scope,
            tools,
            ..Default::default()
        }
    };

    // Ask (current behaviour): per-tool modes pass through unchanged.
    let ask = policy(Scope::Ask);
    assert_eq!(ask.mode_for("asker"), Approval::Ask);
    assert_eq!(ask.mode_for("blocked"), Approval::Deny);
    assert_eq!(ask.mode_for("unset"), Approval::Allow);
    assert!(!ask.full());

    // Auto: per-tool Ask is silenced to Allow, but an explicit Deny still
    // blocks and dangerous commands are NOT auto-approved.
    let auto = policy(Scope::Auto);
    assert_eq!(auto.mode_for("asker"), Approval::Allow);
    assert_eq!(auto.mode_for("blocked"), Approval::Deny);
    assert!(!auto.full());

    // Full: everything Allow except an explicit Deny; dangerous commands
    // auto-approve (full() == true).
    let full = policy(Scope::Full);
    assert_eq!(full.mode_for("asker"), Approval::Allow);
    assert_eq!(full.mode_for("blocked"), Approval::Deny);
    assert!(full.full());
}

#[test]
fn live_approvals_fall_back_to_the_process_default() {
    let mut live = super::LiveApprovals::default();
    live.default.scope = super::Scope::Ask;
    let mut overlay = super::ApprovalPolicy::default();
    overlay.scope = super::Scope::Full;
    live.by_project.insert("proj-a".into(), overlay);
    assert!(live.for_project("proj-a").full());
    assert!(!live.for_project("proj-b").full());
}

#[test]
fn approval_grants_respect_scope_and_persistence() {
    use super::{ApprovalGrantKey, ApprovalGrants};

    let key = ApprovalGrantKey {
        kind: "command".into(),
        target: "shell".into(),
    };
    let mut grants = ApprovalGrants::default();
    assert!(!grants.allows("s1", "p1", &key));

    grants.grant("session", "s1", "p1", key.clone());
    assert!(grants.allows("s1", "p2", &key));
    assert!(!grants.allows("s2", "p1", &key));

    grants.grant("project", "s2", "p1", key.clone());
    assert!(grants.allows("s2", "p1", &key));
    assert!(!grants.allows("s2", "p2", &key));

    let persisted = grants.persisted();
    let loaded = ApprovalGrants::from_persisted(persisted);
    assert!(!loaded.allows("s1", "p2", &key));
    assert!(loaded.allows("s3", "p1", &key));

    grants.grant("global", "s3", "p2", key.clone());
    assert!(grants.allows("any", "any", &key));
}

#[test]
fn approval_grant_key_skips_plan_and_normalizes_shell() {
    use super::{approval_grant_key, ApprovalGrantKey};

    assert_eq!(
        approval_grant_key("Dangerous command detected: rm -rf /tmp/x"),
        Some(ApprovalGrantKey {
            kind: "command".into(),
            target: "shell".into(),
        })
    );
    assert_eq!(
        approval_grant_key("Run tool 'python'?"),
        Some(ApprovalGrantKey {
            kind: "tool".into(),
            target: "python".into(),
        })
    );
    assert_eq!(
        approval_grant_key(&format!(
            "{}[ ] Inspect",
            wisp_tools::plan::PLAN_APPROVAL_PREFIX
        )),
        None
    );
}

#[test]
fn copy_dir_recursive_copies_nested_files() {
    let base = std::env::temp_dir().join(format!(
        "wisp_copy_dir_test_{}_{}",
        std::process::id(),
        line!()
    ));
    let from = base.join("from");
    let to = base.join("to");
    std::fs::create_dir_all(from.join("scripts")).unwrap();
    std::fs::write(from.join("SKILL.md"), "---\nname: x\n---\nbody").unwrap();
    std::fs::write(from.join("scripts").join("run.py"), "print(1)").unwrap();

    copy_dir_recursive(&from, &to).unwrap();

    assert!(to.join("SKILL.md").is_file());
    assert!(to.join("scripts").join("run.py").is_file());
    assert_eq!(
        std::fs::read_to_string(to.join("SKILL.md")).unwrap(),
        "---\nname: x\n---\nbody"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn copy_dir_recursive_refuses_symlinks() {
    let base = std::env::temp_dir().join(format!("wisp_copy_symlink_{}", std::process::id()));
    let from = base.join("from");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::write(base.join("secret"), "key").unwrap();
    std::os::unix::fs::symlink(base.join("secret"), from.join("SKILL.md")).unwrap();
    let error = copy_dir_recursive(&from, &base.join("to")).unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn validate_skill_name_rejects_traversal() {
    use super::validate_skill_name;
    for bad in [
        "",
        "  ",
        "..",
        "../../etc",
        "/etc/passwd",
        "a/b",
        "..\\x",
        "foo/../bar",
    ] {
        assert!(validate_skill_name(bad).is_err(), "should reject {bad:?}");
    }
    for ok in ["literature-review", "my-skill", "Skill_1"] {
        assert!(validate_skill_name(ok).is_ok(), "should accept {ok:?}");
    }
}

#[test]
fn parse_disabled_skills_handles_missing_and_valid() {
    assert!(parse_disabled_skills(None).is_empty());
    assert!(parse_disabled_skills(Some("not json")).is_empty());
    let s = parse_disabled_skills(Some(r#"["literature-review","analysis-workflow"]"#));
    assert!(s.contains("literature-review") && s.contains("analysis-workflow") && s.len() == 2);
}

#[test]
fn resolve_workspace_prefers_env_then_setting_then_default() {
    let default = PathBuf::from("/nonexistent/wisp/default");
    // Blank/whitespace candidates are skipped → default wins (never created).
    assert_eq!(
        resolve_workspace(Some("   ".into()), Some(String::new()), default.clone()),
        default
    );
    assert!(!default.exists());

    let base = std::env::temp_dir().join(format!("wisp_ws_test_{}", uuid::Uuid::new_v4()));
    let env_dir = base.join("env");
    let set_dir = base.join("set");
    // A creatable env path wins over the setting, and gets created.
    assert_eq!(
        resolve_workspace(
            Some(env_dir.to_string_lossy().into_owned()),
            Some(set_dir.to_string_lossy().into_owned()),
            default.clone(),
        ),
        env_dir
    );
    assert!(env_dir.exists());
    // Falls through to the setting when env is absent.
    assert_eq!(
        resolve_workspace(None, Some(set_dir.to_string_lossy().into_owned()), default),
        set_dir
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn parse_skill_tags_normalizes_global_tag_json() {
    let tags = parse_skill_tags(Some(
        serde_json::json!({
            "alpha": [" compute ", "protein", "compute", ""],
            "beta": [],
            "gamma": "bad"
        })
        .to_string(),
    ));

    assert_eq!(
        tags.get("alpha").unwrap(),
        &vec!["compute".to_string(), "protein".to_string()]
    );
    assert!(!tags.contains_key("beta"));
    assert!(!tags.contains_key("gamma"));
}

#[test]
fn parse_enabled_skill_names_uses_none_as_all_enabled() {
    assert!(parse_enabled_skill_names(None).is_none());

    let enabled =
        parse_enabled_skill_names(Some(r#"["alpha", " beta ", "", "alpha"]"#.into())).unwrap();
    assert!(enabled.contains("alpha"));
    assert!(enabled.contains("beta"));
    assert_eq!(enabled.len(), 2);

    assert!(parse_enabled_skill_names(Some("not json".into()))
        .unwrap()
        .is_empty());
}

#[test]
fn mcp_connection_serde_roundtrip() {
    let stdio = McpConnection {
        id: "1".into(),
        name: "local".into(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "python".into(),
            args: vec!["s.py".into()],
            env: vec![wisp_dto::McpSecretEntry::plaintext("K", "secret-value")],
            cwd: None,
        },
        proxy_url: String::new(),
    };
    let http = McpConnection {
        id: "2".into(),
        name: "remote".into(),
        enabled: false,
        transport: McpTransport::Http {
            url: "https://x/mcp".into(),
            headers: vec![wisp_dto::McpSecretEntry::plaintext(
                "Authorization",
                "secret-value",
            )],
            auth: McpHttpAuth::OAuth,
        },
        proxy_url: String::new(),
    };
    for c in [stdio, http] {
        let json = serde_json::to_string(&c).unwrap();
        assert!(
            !json.contains("secret-value"),
            "stored MCP JSON must not contain secret values: {json}"
        );
        let back: McpConnection = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }
    let legacy = r#"{"id":"1","name":"local","enabled":true,"transport":{"kind":"stdio","command":"python","args":["s.py"],"env":[["K","secret-value"]]}}"#;
    let migrated: McpConnection = serde_json::from_str(legacy).unwrap();
    match &migrated.transport {
        McpTransport::Stdio { env, .. } => {
            assert_eq!(env[0].name, "K");
            assert_eq!(env[0].value.as_deref(), Some("secret-value"));
        }
        _ => panic!("expected stdio"),
    }
    // Saved connections without a route inherit Settings → Network.
    assert!(migrated.proxy_url.is_empty());
    let routed: McpConnection = serde_json::from_str(
        r#"{"id":"4","name":"r","enabled":true,"proxy_url":"none","transport":{"kind":"http","url":"u"}}"#,
    )
    .unwrap();
    assert_eq!(routed.proxy_url, "none");
    // tag shape
    let j = serde_json::to_value(&McpConnection {
        id: "3".into(),
        name: "n".into(),
        enabled: true,
        transport: McpTransport::Http {
            url: "u".into(),
            headers: vec![],
            auth: McpHttpAuth::None,
        },
        proxy_url: String::new(),
    })
    .unwrap();
    assert_eq!(j["transport"]["kind"], "http");
    assert_eq!(j["transport"]["auth"], "none");
}

#[test]
fn specialist_prompt_section_appends_identity() {
    let spec = crate::specialists::Specialist {
        id: "sp1".into(),
        name: "Paper hunter".into(),
        icon: String::new(),
        color: String::new(),
        description: "ignored".into(),
        instructions: "You hunt papers.".into(),
        model_id: String::new(),
        review_backend: None,
        skills: None,
        connectors: None,
        builtin: false,
    };
    let s = crate::specialist_prompt_section(&spec);
    assert!(s.starts_with("\n\n## Specialist: Paper hunter\n"));
    assert!(s.contains("You hunt papers."));
    assert!(
        !s.contains("ignored"),
        "description must not enter the prompt"
    );
}

#[test]
fn specialist_section_marker_detects_prior_append() {
    let spec = crate::specialists::Specialist {
        id: "sp1".into(),
        name: "Paper hunter".into(),
        icon: String::new(),
        color: String::new(),
        description: String::new(),
        instructions: "You hunt papers.".into(),
        model_id: String::new(),
        review_backend: None,
        skills: None,
        connectors: None,
        builtin: false,
    };
    let mut prompt = String::from("base prompt");
    let section = crate::specialist_prompt_section(&spec);
    // First append happens; a second pass sees the marker and skips.
    crate::append_specialist_section_once(&mut prompt, &section);
    crate::append_specialist_section_once(&mut prompt, &section);
    assert_eq!(prompt.matches("## Specialist: Paper hunter").count(), 1);
    assert!(prompt.starts_with("base prompt"));
}

#[test]
fn manual_environment_paths_validate_files_without_executing_them() {
    let root =
        std::env::temp_dir().join(format!("wisp-manual-validation-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let executable = root.join("custom python.exe");
    std::fs::write(&executable, b"not an executable; must never be run").unwrap();
    let paths = [
        (
            "python_executable".into(),
            format!(" {} ", executable.display()),
        ),
        ("npm_executable".into(), String::new()),
    ]
    .into();
    assert!(crate::app_commands::validate_local_environment_paths(&paths).is_ok());
    for invalid in [&root, &root.join("missing.exe")] {
        let paths = [(
            "python_executable".into(),
            invalid.to_string_lossy().into_owned(),
        )]
        .into();
        assert!(
            crate::app_commands::validate_local_environment_paths(&paths)
                .unwrap_err()
                .contains("file not found")
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_optional_environment_does_not_fail_startup() {
    let root = std::env::temp_dir().join(format!("wisp-no-python-{}", uuid::Uuid::new_v4()));
    let mut status = crate::app_commands::initial_bootstrap(&root, 3);
    assert!(status.local_environment.is_none());
    crate::app_commands::finish_environment_detection(&mut status, Default::default());
    assert!(status.errors.is_empty());
    assert!(status.local_environment.is_some());
    assert!(!status.python_ok);
    assert!(!root.exists());
    let payload = serde_json::to_value(status).unwrap();
    let ui: wisp_dto::BootstrapStatus = serde_json::from_value(payload).unwrap();
    assert!(ui.local_environment.unwrap().paths.is_empty());
}

#[test]
fn environment_detection_failure_is_advisory_and_paths_are_reported() {
    let mut status = crate::app_commands::initial_bootstrap(std::path::Path::new("unused"), 3);
    crate::app_commands::finish_environment_detection(
        &mut status,
        wisp_dto::LocalEnvironmentStatus {
            paths: [
                ("python_executable".into(), "/existing/python".into()),
                ("rscript_executable".into(), "/existing/Rscript".into()),
            ]
            .into(),
            warning: Some("Could not save detected paths".into()),
        },
    );
    assert!(status.errors.is_empty());
    assert!(status.python_ok);
    assert!(!status.uv_ok);
    assert!(status.local_environment.unwrap().warning.is_some());
}

#[test]
fn environment_detection_reports_the_configured_interpreter_instead_of_another_install() {
    let root = std::env::temp_dir().join(format!("wisp-path-report-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let configured = root.join("custom python");
    std::fs::write(&configured, b"path-only fixture").unwrap();
    let config = serde_json::json!({"python_path": configured});
    let other = Some(root.join("other python"));
    assert_eq!(
        crate::app_commands::configured_or_detected_path(
            &config,
            "python_executable",
            other.clone()
        ),
        Some(configured.clone())
    );
    std::fs::remove_file(&configured).unwrap();
    assert_eq!(
        crate::app_commands::configured_or_detected_path(
            &config,
            "python_executable",
            other.clone()
        ),
        None
    );
    assert_eq!(
        crate::app_commands::configured_or_detected_path(
            &serde_json::json!({}),
            "python_executable",
            other.clone()
        ),
        other
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn capability_skill_counts_use_enabled_bundled_vs_project_added_inventory() {
    let skill = |name: &str, scope: &str, enabled: bool| SkillInfo {
        name: name.into(),
        description: String::new(),
        tags: vec![],
        scope: scope.into(),
        enabled,
        builtin: scope == "bundled",
        managed: false,
        managed_by: None,
        dir: format!("/{scope}/{name}"),
        copies: vec![],
    };
    let skills = vec![
        skill("bundled-on", "bundled", true),
        skill("bundled-off", "bundled", false),
        skill("project", "project", true),
        skill("global", "global", true),
        skill("plugin", "plugin", true),
    ];

    let counts = crate::app_commands::capability_skill_counts(&skills);

    assert_eq!(counts.bundled, 1);
    assert_eq!(counts.project, 3);
    assert_eq!(counts.total(), 4);
}

#[test]
fn macos_close_hides_only_main_window_when_not_quitting() {
    assert!(should_hide_app_on_macos_close("main", false));
    assert!(!should_hide_app_on_macos_close("proj-default", false));
    assert!(!should_hide_app_on_macos_close("home-1", false));
    assert!(!should_hide_app_on_macos_close("main", true));
}

#[test]
fn windows_close_to_tray_applies_only_to_the_main_window() {
    assert!(should_hide_workspace_on_close("main"));
    assert!(!should_hide_workspace_on_close("proj-default"));
    assert!(!should_hide_workspace_on_close("home-1"));
    assert!(!should_hide_workspace_on_close("pet"));
}

#[test]
fn windows_path_repair_recovers_trailing_user_entries() {
    let inherited = r"C:\Windows\System32;C:\TOOLS\;C:\";
    let user = r"C:\IgnoredWithoutSlash;C:\tools\;C:\Users\Ada\AppData\Local\pixi\bin\;D:\";

    assert_eq!(
        super::repair_windows_path(inherited, user),
        r"C:\Windows\System32;C:\TOOLS;C:\;C:\Users\Ada\AppData\Local\pixi\bin;D:\"
    );
}

#[test]
fn project_window_url_carries_the_target_session() {
    assert_eq!(
        super::project_commands::project_window_url("abc", None),
        "index.html?project=abc"
    );
    assert_eq!(
        super::project_commands::project_window_url("abc", Some("s1")),
        "index.html?project=abc&session=s1"
    );
    assert_eq!(super::project_commands::blank_window_url(), "index.html");
}

#[test]
fn default_capability_grants_ipc_to_blank_windows() {
    let spec: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
    assert!(
        spec.get("windows").is_none(),
        "window-scoped grants would leak to MCP child WebViews"
    );
    let windows: Vec<&str> = spec["webviews"]
        .as_array()
        .expect("default capability lists primary WebViews")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(
        windows.contains(&"home-*"),
        "File → New Window labels home-* must be allowed to close themselves: {windows:?}"
    );
    assert!(windows.contains(&"main"));
    assert!(windows.contains(&"proj-*"));
    let permissions: Vec<&str> = spec["permissions"]
        .as_array()
        .expect("default capability lists permissions")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(permissions.contains(&"core:window:allow-close"));
    assert!(permissions.contains(&"core:window:allow-minimize"));
    assert!(permissions.contains(&"core:window:allow-toggle-maximize"));
}

#[test]
fn centered_window_position_centers_over_the_anchor() {
    assert_eq!(
        super::project_commands::centered_window_position((100, 50), (1600, 1000), (1100, 760)),
        (350, 170)
    );
    // A window larger than its anchor overflows symmetrically.
    assert_eq!(
        super::project_commands::centered_window_position((100, 50), (800, 600), (1100, 760)),
        (-50, -30)
    );
    // Anchors on monitors left of/above the primary keep negative origins.
    assert_eq!(
        super::project_commands::centered_window_position((-1600, -50), (1600, 1000), (1100, 760)),
        (-1350, 70)
    );
}

#[tokio::test]
async fn project_workspace_data_deletion_removes_only_the_resolved_project_directory() {
    let root = std::env::temp_dir().join(format!("wisp_project_delete_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(root.join("data").join("results.csv"), b"value\n1\n").unwrap();

    let target =
        super::project_commands::project_workspace_delete_target(root.to_string_lossy().as_ref())
            .unwrap()
            .unwrap();
    super::project_commands::delete_project_workspace_data(target)
        .await
        .unwrap();

    assert!(!root.exists());
}

#[test]
fn project_workspace_data_deletion_rejects_filesystem_root() {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let root = temp.ancestors().last().unwrap();
    let error =
        super::project_commands::project_workspace_delete_target(root.to_string_lossy().as_ref())
            .unwrap_err();
    assert_eq!(error, "Refusing to delete a filesystem root.");
}

#[test]
fn app_activation_restores_workspaces_but_keeps_native_host_contexts_hidden() {
    assert!(should_activate_workspace_window("main"));
    assert!(should_activate_workspace_window("proj-default"));
    assert!(!should_activate_workspace_window("pet"));
    assert!(!should_activate_workspace_window("native-settings-123"));
}

#[test]
fn window_focus_tracking_survives_unordered_focus_handoff() {
    let assert_reset = || assert!(super::focused_window_labels().is_empty());
    assert_reset();
    super::record_window_focus("main", true);
    assert!(super::focused_window_labels().contains("main"));
    // Focus moves main → project window; gain may arrive before loss.
    super::record_window_focus("proj-a", true);
    super::record_window_focus("main", false);
    assert_eq!(
        super::focused_window_labels(),
        HashSet::from(["proj-a".to_string()])
    );
    // Destroyed window must not pin the app as focused forever.
    super::record_window_focus("proj-a", false);
    assert_reset();
}

#[test]
fn session_notice_reaches_only_windows_of_other_projects() {
    let active_projects = HashMap::from([
        ("main".to_string(), "project-a".to_string()),
        ("proj-b".to_string(), "project-b".to_string()),
        ("proj-b2".to_string(), "project-b".to_string()),
        ("proj-c".to_string(), "project-c".to_string()),
        ("pet".to_string(), "project-a".to_string()),
    ]);
    assert_eq!(
        super::foreign_notice_labels("project-b", &active_projects),
        vec!["main".to_string(), "proj-c".to_string()],
    );
    // Only the owning project is open: nobody needs a cross-project notice.
    let only_b = HashMap::from([("proj-b".to_string(), "project-b".to_string())]);
    assert!(super::foreign_notice_labels("project-b", &only_b).is_empty());
}

// Foreground suppression is per session, not per app (#1619): the user working
// in project A's window must still hear that project B's conversation ended.
#[test]
fn notification_is_silent_only_for_the_session_shown_in_a_foreground_window() {
    let viewed = HashMap::from([
        ("main".to_string(), "session-a".to_string()),
        ("proj-b".to_string(), "session-b".to_string()),
    ]);
    let front = |labels: &[&str]| labels.iter().map(|l| l.to_string()).collect::<HashSet<_>>();

    // Project A in front, project B's conversation ends in the background.
    assert!(!super::session_in_foreground(
        &front(&["main"]),
        "session-b",
        &viewed
    ));
    // The user is looking at the conversation that just ended.
    assert!(super::session_in_foreground(
        &front(&["proj-b"]),
        "session-b",
        &viewed
    ));
    // Same project window, but another conversation is on screen.
    assert!(!super::session_in_foreground(
        &front(&["main"]),
        "session-a-sibling",
        &viewed
    ));
    // Every window in the background keeps the existing behaviour.
    assert!(!super::session_in_foreground(
        &front(&[]),
        "session-a",
        &viewed
    ));
    // A focused window that views nothing (home / assistant) never silences.
    assert!(!super::session_in_foreground(
        &front(&["home-1"]),
        "session-a",
        &viewed
    ));
}

// Click-to-open (#434, #499): a notification arms one navigation for its
// window, and native activation/focus consumes the exact payload only once.
#[test]
fn pending_notify_target_fires_once_per_window() {
    let target = serde_json::json!({ "projectId": "project-499", "sessionId": "s1" });
    super::pending_notify_targets()
        .lock()
        .unwrap()
        .insert("proj-434".into(), target.clone());
    assert!(super::claim_notify_activation("proj-434", true));
    assert!(!super::claim_notify_activation("proj-434", true));
    assert!(super::claim_notify_activation("unresolved-project", false));
}

#[test]
fn session_notification_stays_in_its_origin_window_with_same_project_peers() {
    let active_projects = HashMap::from([
        ("main".to_string(), "workspace".to_string()),
        ("proj-workspace".to_string(), "workspace".to_string()),
    ]);
    let active_frames = HashMap::from([
        ("main".to_string(), "session-a".to_string()),
        ("proj-workspace".to_string(), "session-b".to_string()),
    ]);

    assert_eq!(
        super::select_notification_window(
            Some("proj-workspace"),
            "session-b",
            Some("workspace"),
            &active_projects,
            &active_frames,
        )
        .map(|selection| (selection.label, selection.arm_focus_navigation)),
        Some(("proj-workspace".to_string(), true)),
    );
}

#[test]
fn session_notification_falls_back_to_the_window_viewing_the_session() {
    let active_projects = HashMap::from([
        ("main".to_string(), "workspace".to_string()),
        ("proj-workspace".to_string(), "workspace".to_string()),
    ]);
    let active_frames = HashMap::from([
        ("main".to_string(), "session-a".to_string()),
        ("proj-workspace".to_string(), "session-b".to_string()),
    ]);

    assert_eq!(
        super::select_notification_window(
            Some("closed-window"),
            "session-b",
            Some("workspace"),
            &active_projects,
            &active_frames,
        )
        .map(|selection| (selection.label, selection.arm_focus_navigation)),
        Some(("proj-workspace".to_string(), true)),
    );
}

#[test]
fn session_notification_ignores_an_origin_window_that_switched_projects() {
    let active_projects = HashMap::from([
        ("main".to_string(), "project-b".to_string()),
        ("proj-a".to_string(), "project-a".to_string()),
    ]);
    let active_frames = HashMap::from([
        ("main".to_string(), "session-b".to_string()),
        ("proj-a".to_string(), "session-a".to_string()),
    ]);

    assert_eq!(
        super::select_notification_window(
            Some("main"),
            "session-a",
            Some("project-a"),
            &active_projects,
            &active_frames,
        )
        .map(|selection| (selection.label, selection.arm_focus_navigation)),
        Some(("proj-a".to_string(), true)),
    );
}

#[test]
fn foreign_project_notification_fallback_never_arms_focus_navigation() {
    let active_projects = HashMap::from([("main".to_string(), "project-b".to_string())]);
    let active_frames = HashMap::from([("main".to_string(), "session-b".to_string())]);

    assert_eq!(
        super::select_notification_window(
            Some("main"),
            "session-a",
            Some("project-a"),
            &active_projects,
            &active_frames,
        )
        .map(|selection| (selection.label, selection.arm_focus_navigation)),
        Some(("main".to_string(), false)),
    );
}

#[test]
fn session_surfaces_include_every_window_of_the_owning_project() {
    let mut active_projects = HashMap::from([
        ("main".to_string(), "workspace".to_string()),
        ("proj-workspace".to_string(), "workspace".to_string()),
        ("proj-other".to_string(), "other".to_string()),
        ("pet".to_string(), "workspace".to_string()),
    ]);
    let active_frames = HashMap::from([
        ("main".to_string(), "session-a".to_string()),
        ("proj-workspace".to_string(), "session-b".to_string()),
        ("proj-other".to_string(), "session-c".to_string()),
    ]);

    assert_eq!(
        super::session_surface_window_labels(
            Some("main"),
            "session-a",
            Some("workspace"),
            &active_projects,
            &active_frames,
        ),
        vec!["main".to_string(), "proj-workspace".to_string()],
    );
    // Window labels survive project switches. Routing, focusing and title
    // updates must use the current binding even without a viewed session.
    active_projects.insert("proj-workspace".into(), "other".into());
    active_projects.insert("proj-other".into(), "workspace".into());
    assert_eq!(
        super::session_surface_window_labels(
            None,
            "",
            Some("workspace"),
            &active_projects,
            &active_frames
        ),
        vec!["main".to_string(), "proj-other".to_string()],
    );
}

#[test]
fn session_surfaces_never_fall_back_onto_a_foreign_project() {
    let active_projects = HashMap::from([("main".to_string(), "project-b".to_string())]);
    let active_frames = HashMap::from([("main".to_string(), "session-b".to_string())]);

    assert!(super::session_surface_window_labels(
        Some("main"),
        "session-a",
        Some("project-a"),
        &active_projects,
        &active_frames,
    )
    .is_empty());
}

#[test]
fn session_surfaces_without_project_id_only_hit_windows_viewing_the_session() {
    let active_projects = HashMap::from([
        ("main".to_string(), "workspace".to_string()),
        ("proj-workspace".to_string(), "workspace".to_string()),
    ]);
    let active_frames = HashMap::from([
        ("main".to_string(), "session-a".to_string()),
        ("proj-workspace".to_string(), "session-b".to_string()),
    ]);

    assert_eq!(
        super::session_surface_window_labels(
            Some("proj-workspace"),
            "session-b",
            None,
            &active_projects,
            &active_frames,
        ),
        vec!["proj-workspace".to_string()],
    );
}

// Queue (#433): the enqueue/driver protocol must (a) claim exactly one driver,
// (b) drain FIFO, and (c) let a later enqueue re-claim after the queue empties —
// otherwise an item enqueued just as the driver exits would strand with no runner.
#[test]
fn queue_driver_claim_is_single_and_reclaimable() {
    use std::sync::atomic::Ordering;
    let item = |id: u64| QueuedItem {
        id,
        message: format!("m{id}"),
        attachments: vec![],
        references: vec![],
        unattended: false,
    };
    let rt = SessionRuntime::new();

    // First enqueue claims the driver slot; a concurrent second must not.
    rt.queued.lock().unwrap().push(item(1));
    assert!(
        !rt.draining.swap(true, Ordering::SeqCst),
        "first enqueue claims the driver"
    );
    rt.queued.lock().unwrap().push(item(2));
    assert!(
        rt.draining.swap(true, Ordering::SeqCst),
        "second enqueue sees a driver already running"
    );

    // The driver drains FIFO from the front.
    assert_eq!(rt.queued.lock().unwrap().remove(0).id, 1);
    assert_eq!(rt.queued.lock().unwrap().remove(0).id, 2);

    // Empty → the driver clears the flag under the queued lock and exits.
    {
        let q = rt.queued.lock().unwrap();
        assert!(q.is_empty());
        rt.draining.store(false, Ordering::SeqCst);
    }

    // A later enqueue re-claims the slot rather than stranding.
    rt.queued.lock().unwrap().push(item(3));
    assert!(
        !rt.draining.swap(true, Ordering::SeqCst),
        "post-drain enqueue re-claims the driver"
    );
}

#[test]
fn unconsumed_cutin_returns_to_the_front_of_the_queue() {
    let rt = SessionRuntime::new();
    rt.queued.lock().unwrap().push(QueuedItem {
        id: 7,
        message: "close tabs".into(),
        attachments: vec![],
        references: vec![],
        unattended: false,
    });

    begin_queued_cutin(&rt, 7).unwrap();
    assert!(rt.queued.lock().unwrap().is_empty());
    assert_eq!(take_next_queued_turn(&rt).unwrap().message, "close tabs");
    assert!(rt.pending_guidance.lock().unwrap().is_empty());
    assert!(take_next_queued_turn(&rt).is_none());
}

#[test]
fn consumed_cutin_is_not_queued_again() {
    let rt = SessionRuntime::new();
    rt.queued.lock().unwrap().push(QueuedItem {
        id: 8,
        message: "use tab.close".into(),
        attachments: vec![],
        references: vec![],
        unattended: false,
    });

    begin_queued_cutin(&rt, 8).unwrap();
    rt.pending_guidance.lock().unwrap().clear();
    assert!(take_next_queued_turn(&rt).is_none());
    assert!(rt.queued.lock().unwrap().is_empty());
    assert!(rt.queued_cutins.lock().unwrap().is_empty());
}

#[tokio::test]
async fn queued_cutin_precedes_the_fifo_driver_already_waiting_for_the_turn() {
    let rt = Arc::new(SessionRuntime::new());
    for id in [1, 2, 3] {
        rt.queued.lock().unwrap().push(QueuedItem {
            id,
            message: format!("message {id}"),
            attachments: vec![format!("file-{id}.png")],
            references: vec![],
            unattended: false,
        });
    }
    rt.draining.store(true, std::sync::atomic::Ordering::SeqCst);
    let current = rt.workflow.clone().lock_owned().await;
    let (waiting_tx, waiting_rx) = tokio::sync::oneshot::channel();
    let driver_rt = rt.clone();
    let driver = tokio::spawn(async move {
        let lock = driver_rt.workflow.clone().lock_owned();
        tokio::pin!(lock);
        // Poll the lock once so this driver is ahead of any later waiter.
        assert!(futures_util::poll!(&mut lock).is_pending());
        waiting_tx.send(()).unwrap();
        let _guard = lock.await;
        take_next_queued_turn(&driver_rt).unwrap()
    });
    waiting_rx.await.unwrap();
    begin_queued_cutin(&rt, 3).unwrap();
    drop(current);
    let first = driver.await.unwrap();
    assert_eq!(
        first.id, 3,
        "a pending cut-in must precede normal queued messages"
    );
    assert_eq!(first.attachments, ["file-3.png"]);
    assert!(rt.pending_guidance.lock().unwrap().is_empty());
    let _guard = rt.workflow.lock().await;
    assert_eq!(take_next_queued_turn(&rt).unwrap().id, 1);
    assert_eq!(take_next_queued_turn(&rt).unwrap().id, 2);
    assert!(take_next_queued_turn(&rt).is_none());
    assert!(!rt.draining.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn queued_cutin_handoff_preserves_arrival_order_and_does_not_steal_direct_guidance() {
    let rt = SessionRuntime::new();
    for id in [1, 2, 3] {
        rt.queued.lock().unwrap().push(QueuedItem {
            id,
            message: format!("message {id}"),
            attachments: vec![],
            references: vec![],
            unattended: false,
        });
    }
    let consumed = begin_queued_cutin(&rt, 2).unwrap();
    assert!(
        begin_queued_cutin(&rt, 2).is_none(),
        "repeated clicks must not duplicate an offer"
    );
    rt.pending_guidance
        .lock()
        .unwrap()
        .retain(|(id, _)| *id != consumed);
    begin_queued_cutin(&rt, 3).unwrap();
    begin_queued_cutin(&rt, 1).unwrap();
    rt.pending_guidance
        .lock()
        .unwrap()
        .push((999, "direct guide".into()));
    assert_eq!(take_next_queued_turn(&rt).unwrap().id, 3);
    assert_eq!(take_next_queued_turn(&rt).unwrap().id, 1);
    assert!(take_next_queued_turn(&rt).is_none());
    assert_eq!(
        *rt.pending_guidance.lock().unwrap(),
        [(999, "direct guide".into())]
    );
}

// Reorder (#433): move swaps with the neighbour and clamps at both ends, so the
// driver (which drains front-first) runs items in the user's chosen order.
#[test]
fn queue_reorder_swaps_and_clamps() {
    let item = |id: u64| QueuedItem {
        id,
        message: format!("m{id}"),
        attachments: vec![],
        references: vec![],
        unattended: false,
    };
    let ids = |q: &[QueuedItem]| q.iter().map(|it| it.id).collect::<Vec<_>>();

    let mut q = vec![item(1), item(2), item(3)]; // A, B, C
    super::swap_queued_toward(&mut q, 3, true); // C up → A, C, B
    assert_eq!(ids(&q), [1, 3, 2]);
    super::swap_queued_toward(&mut q, 1, false); // A down → C, A, B
    assert_eq!(ids(&q), [3, 1, 2]);
    super::swap_queued_toward(&mut q, 3, true); // C already first → no-op
    assert_eq!(ids(&q), [3, 1, 2]);
    super::swap_queued_toward(&mut q, 2, false); // B already last → no-op
    assert_eq!(ids(&q), [3, 1, 2]);
    super::swap_queued_toward(&mut q, 99, true); // unknown id → no-op
    assert_eq!(ids(&q), [3, 1, 2]);
}

#[test]
fn follow_up_questions_parse_exactly_three_distinct_options() {
    assert_eq!(
        parse_follow_up_questions("```json\n[\"One?\", \"Two?\", \"Three?\"]\n```").unwrap(),
        ["One?", "Two?", "Three?"]
    );
    assert!(parse_follow_up_questions("[\"Same?\", \"Same?\", \"Third?\"]").is_err());
}

#[test]
fn startup_timeline_returns_phase_results_and_names_the_slowest_phase() {
    let mut timeline = StartupTimeline::default();
    let fast = timeline.record("fast", || 1_u32);
    let slow = timeline.record("slow", || "store");
    assert_eq!(fast, 1);
    assert_eq!(slow, "store");

    // Pin the measured durations instead of racing wall-clock sleeps, so the
    // ordering assertions below are deterministic.
    timeline.phases[0].1 = std::time::Duration::from_millis(1);
    timeline.phases[1].1 = std::time::Duration::from_millis(20);

    let summary = timeline.summary();
    assert!(summary.starts_with("total=21ms"), "{summary}");
    let slow_at = summary.find("slow=20ms").expect("slow phase reported");
    let fast_at = summary.find("fast=1ms").expect("fast phase reported");
    assert!(
        slow_at < fast_at,
        "slowest phase must come first: {summary}"
    );
    assert_eq!(timeline.total(), std::time::Duration::from_millis(21));
}

#[test]
fn startup_timeline_summary_holds_without_any_phase() {
    let timeline = StartupTimeline::default();
    assert_eq!(timeline.summary(), "total=0ms");
    assert_eq!(timeline.total(), std::time::Duration::ZERO);
}

#[test]
fn startup_report_grows_as_the_launch_progresses() {
    let mut report = StartupReport::default();
    assert_eq!(report.summary(), "");

    report.setup = "total=120ms store=90ms".into();
    assert_eq!(report.summary(), "total=120ms store=90ms");

    // A blank window that outlives `setup` by minutes points away from the
    // backend, so the report must keep both numbers side by side.
    report.window_ready_ms = Some(600_000);
    report.deferred_ms = Some(4_200);
    assert_eq!(
        report.summary(),
        "total=120ms store=90ms window_ready=600000ms deferred=4200ms"
    );
}

#[test]
fn navigation_guard_allows_only_app_origins() {
    let allowed = [
        "tauri://localhost/",
        "tauri://localhost/index.html",
        "http://tauri.localhost/",
        "https://tauri.localhost/",
        "http://localhost:1421/",
        "about:blank",
    ];
    for url in allowed {
        assert!(
            navigation_allowed(&tauri::Url::parse(url).unwrap()),
            "{url} should be allowed"
        );
    }

    let blocked = [
        "https://example.com/page",
        "http://evil.example/figures/plot.png",
        // Host-suffix lookalikes must not pass as the dev server.
        "http://localhost.evil.example/",
        "https://not-tauri.localhost/",
        "file:///etc/passwd",
        "javascript:alert(1)",
    ];
    for url in blocked {
        assert!(
            !navigation_allowed(&tauri::Url::parse(url).unwrap()),
            "{url} should be blocked"
        );
    }
}

#[test]
fn desktop_app_icon_preserves_the_three_wisp_design_across_platforms() {
    let svg = include_str!("../icons/app-icon.svg");
    let rounded = include_str!("../icons/app-icon-rounded.svg");
    let macos = include_str!("../icons/app-icon-macos.svg");
    let dark = include_str!("../icons/app-icon-dark.svg");
    let script = include_str!("../gen-icons.ps1");
    let symbol = |source: &str| {
        source[source.find("<g ").unwrap()..source.find("</g>").unwrap()].to_string()
    };
    for variant in [rounded, macos, dark] {
        assert_eq!(symbol(svg), symbol(variant), "preserve the original arcs");
    }
    assert_eq!(svg.matches("<path ").count(), 3);
    assert!(
        svg.contains("translate(60.93466123858796 64) scale(1.04)"),
        "preserve the standalone symbol's optical centering and proportions"
    );
    assert!(!svg.contains("rx="), "store/mobile master stays square");
    assert!(rounded.contains("rx=\"26\""));
    assert!(macos.contains("rx=\"26\"") && macos.contains("viewBox=\"-16 -16 160 160\""));
    for source in [svg, rounded, macos] {
        assert!(source.contains("#0D9488") && source.contains("#FAF9F6"));
    }
    assert!(dark.contains("#2DA898") && dark.contains("#171614"));
    for master in ["app-icon.svg", "app-icon-rounded.svg", "app-icon-macos.svg"] {
        assert!(script
            .lines()
            .any(|line| line.contains("Resolve-Path") && line.contains(master)));
    }
    assert!(script.contains("(Join-Path $macOut \"icon.icns\") \"icons/icon.icns\""));
}

#[test]
fn desktop_app_icon_packaged_bitmaps_have_the_new_mark_and_platform_margins() {
    // Inspect the shipped images, so replacing only the SVG while leaving old
    // DNA bitmaps in the installer cannot pass this regression check.
    let check_badge = |png: &[u8], size: u32, macos: bool| {
        let bitmap = image::load_from_memory(png).unwrap().to_rgba8();
        assert_eq!(bitmap.dimensions(), (size, size));
        let off_white = image::Rgba([250, 249, 246, 255]);
        let teal = image::Rgba([13, 148, 136, 255]);
        assert_eq!(bitmap.get_pixel(0, 0)[3], 0, "transparent corners");
        assert_eq!(*bitmap.get_pixel(size / 2, size / 2), off_white);
        assert_eq!(
            *bitmap.get_pixel(if macos { size * 3 / 4 } else { size * 4 / 5 }, size / 2),
            teal,
            "the outer wisp must remain visible"
        );
        assert_eq!(
            bitmap.get_pixel(size / 2, size / 20)[3],
            if macos { 0 } else { 255 },
            "only the macOS ICNS has a transparent outer margin"
        );
    };
    for (png, size) in [
        (include_bytes!("../icons/32x32.png").as_slice(), 32),
        (include_bytes!("../icons/64x64.png").as_slice(), 64),
        (include_bytes!("../icons/128x128.png").as_slice(), 128),
        (include_bytes!("../icons/128x128@2x.png").as_slice(), 256),
        (include_bytes!("../icons/icon.png").as_slice(), 512),
    ] {
        check_badge(png, size, false);
    }

    // The ICO's 256px entry is PNG encoded; inspect it without a new decoder
    // dependency. Smaller entries use the ICO bitmap format.
    let ico = include_bytes!("../icons/icon.ico");
    assert_eq!(&ico[..4], &[0, 0, 1, 0]);
    let count = u16::from_le_bytes(ico[4..6].try_into().unwrap()) as usize;
    let entry = ico[6..6 + 16 * count]
        .chunks_exact(16)
        .find(|entry| entry[0] == 0 && entry[1] == 0)
        .expect("ICO must contain a 256px layer");
    let length = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
    let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
    check_badge(&ico[offset..offset + length], 256, false);

    // ICNS chunks include PNG layers; check the largest Retina layer to catch
    // accidentally packaging the full square or Windows variant on macOS.
    let icns = include_bytes!("../icons/icon.icns");
    assert_eq!(&icns[..4], b"icns");
    let mut offset = 8;
    let mut found_retina = false;
    while offset < icns.len() {
        let length = u32::from_be_bytes(icns[offset + 4..offset + 8].try_into().unwrap()) as usize;
        assert!(length >= 8 && offset + length <= icns.len());
        if &icns[offset..offset + 4] == b"ic10" {
            check_badge(&icns[offset + 8..offset + length], 1024, true);
            found_retina = true;
        }
        offset += length;
    }
    assert!(found_retina, "ICNS must contain the 1024px Retina layer");
}

#[test]
fn desktop_app_icon_native_catalog_matches_its_sources_and_bundle_config() {
    use sha2::{Digest, Sha256};

    // This portable check needs neither Xcode nor a live macOS desktop. The
    // generation script verifies the compiled catalog with Apple's assetutil.
    let provenance: serde_json::Value =
        serde_json::from_str(include_str!("../icons/macos-icon-build.json")).unwrap();
    for appearance in ["NSAppearanceNameAqua", "NSAppearanceNameDarkAqua"] {
        assert!(provenance["appearances"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == appearance));
    }
    for (path, expected) in provenance["sha256"].as_object().unwrap() {
        let bytes = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
        assert_eq!(
            hex::encode(Sha256::digest(bytes)),
            expected.as_str().unwrap(),
            "{path} changed; regenerate with python3 src-tauri/gen-icons-macos.py"
        );
    }
    let macos: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.macos.conf.json")).unwrap();
    assert_eq!(
        macos["bundle"]["macOS"]["files"]["Resources/Assets.car"],
        "icons/Assets.car"
    );
    assert!(include_str!("../Info.plist").contains("<string>Wisp</string>"));
    let native: serde_json::Value =
        serde_json::from_str(include_str!("../icons/Wisp.icon/icon.json")).unwrap();
    let images = &native["groups"][0]["layers"][0]["image-name-specializations"];
    assert_eq!(images[0]["value"], "wisp-light.svg");
    assert_eq!(images[1]["appearance"], "dark");
    assert_eq!(images[1]["value"], "wisp-dark.svg");
}

async fn open_temp_store(prefix: &str) -> (wisp_store::Store, PathBuf) {
    let path = std::env::temp_dir().join(format!("{prefix}_{}.sqlite", uuid::Uuid::new_v4()));
    let store = wisp_store::Store::open(&path).await.unwrap();
    (store, path)
}

fn cleanup_temp_store(store: wisp_store::Store, path: PathBuf) {
    drop(store);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
}

#[tokio::test]
async fn project_approval_overlay_does_not_change_the_global_policy() {
    let (store, path) = open_temp_store("wisp_approval_overlay").await;
    super::save_json_setting(&store, "approval_scope", &"ask")
        .await
        .unwrap();
    super::save_json_setting(
        &store,
        "tool_approvals",
        &HashMap::<String, String>::from([("shell".into(), "ask".into())]),
    )
    .await
    .unwrap();

    let written = super::persist_approval_scope_overlay(&store, Ok("proj-a".into()), "full")
        .await
        .unwrap();
    assert_eq!(written, "proj-a");
    super::persist_tool_approval_overlay(
        &store,
        Ok("proj-a".into()),
        "shell".into(),
        "allow".into(),
    )
    .await
    .unwrap();
    super::persist_skip_connectors_overlay(&store, Ok("proj-a".into()), "mcp_bio".into(), true)
        .await
        .unwrap();

    assert_eq!(
        super::load_approval_scope_for(&store, None).await.as_str(),
        "ask"
    );
    assert_eq!(
        super::load_approval_scope_for(&store, Some("proj-a"))
            .await
            .as_str(),
        "full"
    );
    assert_eq!(
        super::load_approval_scope_for(&store, Some("proj-b"))
            .await
            .as_str(),
        "ask"
    );
    assert_eq!(
        store.get_setting("approval_scope:proj-a").await.unwrap(),
        Some(serde_json::to_string("full").unwrap())
    );
    assert_eq!(
        super::load_tool_approvals_for(&store, None)
            .await
            .get("shell")
            .map(String::as_str),
        Some("ask")
    );
    assert_eq!(
        super::load_tool_approvals_for(&store, Some("proj-a"))
            .await
            .get("shell"),
        None
    );
    assert!(super::load_skip_connectors_for(&store, Some("proj-a"))
        .await
        .contains("mcp_bio"));
    assert!(!super::load_skip_connectors_for(&store, Some("proj-b"))
        .await
        .contains("mcp_bio"));
    cleanup_temp_store(store, path);
}

#[tokio::test]
async fn unbound_window_approval_overlay_setters_do_not_write_global_keys() {
    let (store, path) = open_temp_store("wisp_approval_unbound").await;
    let unbound = Err(super::BLANK_WINDOW_NO_PROJECT.to_string());

    let scope_err = super::persist_approval_scope_overlay(&store, unbound.clone(), "full")
        .await
        .unwrap_err();
    let tool_err =
        super::persist_tool_approval_overlay(&store, unbound.clone(), "shell".into(), "ask".into())
            .await
            .unwrap_err();
    let skip_err = super::persist_skip_connectors_overlay(&store, unbound, "mcp_bio".into(), true)
        .await
        .unwrap_err();

    assert_eq!(scope_err, super::BLANK_WINDOW_NO_PROJECT);
    assert_eq!(tool_err, super::BLANK_WINDOW_NO_PROJECT);
    assert_eq!(skip_err, super::BLANK_WINDOW_NO_PROJECT);
    assert!(store.get_setting("approval_scope").await.unwrap().is_none());
    assert!(store.get_setting("tool_approvals").await.unwrap().is_none());
    assert!(store
        .get_setting("skip_approval_connectors")
        .await
        .unwrap()
        .is_none());

    super::persist_approval_scope_overlay(&store, Ok("proj-a".into()), "full")
        .await
        .unwrap();
    assert!(store.get_setting("approval_scope").await.unwrap().is_none());
    assert!(store
        .get_setting("approval_scope:proj-a")
        .await
        .unwrap()
        .is_some());
    cleanup_temp_store(store, path);
}

#[test]
fn project_approval_overlay_clears_idle_agents_only_for_that_project() {
    use std::sync::atomic::Ordering;

    let owned_runtime = Arc::new(SessionRuntime::new());
    let other_runtime = Arc::new(SessionRuntime::new());
    let mut sessions = HashMap::new();
    sessions.insert("sess-a".into(), owned_runtime.clone());
    sessions.insert("sess-b".into(), other_runtime.clone());
    let owned = HashSet::from(["sess-a".to_string()]);

    super::invalidate_idle_agents_owned(&sessions, &owned);

    assert_eq!(
        owned_runtime.agent_config_generation.load(Ordering::SeqCst),
        1
    );
    assert_eq!(
        other_runtime.agent_config_generation.load(Ordering::SeqCst),
        0
    );
}

#[test]
fn native_connector_inventory_matches_dispatch_without_python_resources() {
    let catalog = wisp_bio::catalog();
    let map = super::build_tool_connector_map();
    assert_eq!(map.len(), catalog.len());
    for (domain, schema) in catalog {
        assert_eq!(
            map.get(&schema.function.name).map(String::as_str),
            Some(domain)
        );
    }
    let servers = super::list_mcp_servers(std::path::Path::new("nonexistent-wisp-project"));
    assert!(servers.contains(&"mcp_pubmed".to_string()));
    assert_eq!(servers.len(), super::bio_domains().len());
}

#[test]
fn plugin_mcp_passthrough_allowlist_keeps_user_dirs_and_excludes_github_tokens() {
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
    ] {
        assert!(
            super::PLUGIN_MCP_ENV_PASSTHROUGH.contains(&key),
            "{key} must stay on the plugin MCP allowlist"
        );
    }
    for key in ["GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN"] {
        assert!(
            !super::PLUGIN_MCP_ENV_PASSTHROUGH.contains(&key),
            "{key} must not be copied into plugin MCP children"
        );
    }
}

#[test]
fn plugin_mcp_passthrough_copies_user_dirs_without_github_tokens() {
    let env = super::plugin_mcp_passthrough_env_from(|key| match key {
        "USERPROFILE" => Some(OsString::from(r"C:\Users\wisp-plugin-test")),
        "APPDATA" => Some(OsString::from(r"C:\Users\wisp-plugin-test\AppData\Roaming")),
        "LOCALAPPDATA" => Some(OsString::from(r"C:\Users\wisp-plugin-test\AppData\Local")),
        "HOMEDRIVE" => Some(OsString::from("C:")),
        "HOMEPATH" => Some(OsString::from(r"\Users\wisp-plugin-test")),
        "HOME" => Some(OsString::from("/home/wisp-plugin-test")),
        "XDG_CONFIG_HOME" => Some(OsString::from("/home/wisp-plugin-test/.config")),
        "GH_TOKEN" | "GITHUB_TOKEN" => Some(OsString::from("should-not-leak")),
        _ => None,
    });
    let map = env
        .into_iter()
        .map(|(key, value)| (key.into_string().unwrap(), value.into_string().unwrap()))
        .collect::<HashMap<_, _>>();
    assert_eq!(map["USERPROFILE"], r"C:\Users\wisp-plugin-test");
    assert_eq!(map["APPDATA"], r"C:\Users\wisp-plugin-test\AppData\Roaming");
    assert_eq!(
        map["LOCALAPPDATA"],
        r"C:\Users\wisp-plugin-test\AppData\Local"
    );
    assert_eq!(map["HOME"], "/home/wisp-plugin-test");
    assert_eq!(map["XDG_CONFIG_HOME"], "/home/wisp-plugin-test/.config");
    assert!(!map.contains_key("GH_TOKEN"));
    assert!(!map.contains_key("GITHUB_TOKEN"));
    assert!(!map.values().any(|value| value.contains("should-not-leak")));
}

#[test]
fn plugin_mcp_subprocess_sees_user_dirs_but_not_github_tokens() {
    let pairs = super::plugin_mcp_passthrough_env_from(|key| match key {
        "USERPROFILE" => Some(OsString::from(r"C:\Users\wisp-plugin-test")),
        "APPDATA" => Some(OsString::from(r"C:\Users\wisp-plugin-test\AppData\Roaming")),
        "LOCALAPPDATA" => Some(OsString::from(r"C:\Users\wisp-plugin-test\AppData\Local")),
        "HOME" => Some(OsString::from("/home/wisp-plugin-test")),
        "XDG_CONFIG_HOME" => Some(OsString::from("/home/wisp-plugin-test/.config")),
        "GH_TOKEN" | "GITHUB_TOKEN" => Some(OsString::from("should-not-leak")),
        "PATH" | "SYSTEMROOT" | "SYSTEMDRIVE" | "PATHEXT" | "COMSPEC" | "TEMP" | "TMP"
        | "TMPDIR" | "LANG" | "LC_ALL" => std::env::var_os(key),
        _ => None,
    });

    let mut command = std::process::Command::new("unused");
    command.env("GH_TOKEN", "should-not-leak");
    command.env("GITHUB_TOKEN", "should-not-leak");
    command.env_clear();
    command.envs(pairs.iter().cloned());
    let assigned = command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect::<HashMap<_, _>>();
    assert_eq!(
        assigned.get("APPDATA").and_then(Option::as_deref),
        Some(r"C:\Users\wisp-plugin-test\AppData\Roaming")
    );
    assert_eq!(
        assigned.get("USERPROFILE").and_then(Option::as_deref),
        Some(r"C:\Users\wisp-plugin-test")
    );
    assert!(!assigned.contains_key("GH_TOKEN"));
    assert!(!assigned.contains_key("GITHUB_TOKEN"));

    let dump = dump_child_env(&pairs);
    assert!(
        dump.lines().any(|line| line
            .eq_ignore_ascii_case(r"APPDATA=C:\Users\wisp-plugin-test\AppData\Roaming")
            || line == r"APPDATA=C:\Users\wisp-plugin-test\AppData\Roaming"),
        "child missing APPDATA: {dump}"
    );
    assert!(
        dump.lines().any(|line| line
            .eq_ignore_ascii_case(r"USERPROFILE=C:\Users\wisp-plugin-test")
            || line == r"USERPROFILE=C:\Users\wisp-plugin-test"),
        "child missing USERPROFILE: {dump}"
    );
    assert!(
        !dump.contains("should-not-leak"),
        "child leaked a GitHub token: {dump}"
    );
    assert!(
        !dump
            .lines()
            .any(|line| line.to_ascii_uppercase().starts_with("GH_TOKEN=")
                || line.to_ascii_uppercase().starts_with("GITHUB_TOKEN=")),
        "child inherited a GitHub token variable: {dump}"
    );
}

fn dump_child_env(pairs: &[(OsString, OsString)]) -> String {
    let mut command = if cfg!(windows) {
        let comspec = std::env::var_os("COMSPEC")
            .unwrap_or_else(|| OsString::from(r"C:\Windows\System32\cmd.exe"));
        let mut command = std::process::Command::new(comspec);
        command.args(["/C", "set"]);
        command
    } else {
        std::process::Command::new("/usr/bin/env")
    };
    command.env_clear();
    command.envs(pairs.iter().cloned());
    let output = command.output().expect("spawn plugin MCP env dump");
    assert!(
        output.status.success(),
        "env dump failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}
#[tokio::test(start_paused = true)]
async fn mcp_app_default_allows_calls_longer_than_old_limits() {
    assert!(super::MCP_APP_TOOL_CALL_TIMEOUT.is_none());
    let task = tokio::spawn(async {
        let server = FakeAppServer {
            connector_id: "figure-library".into(),
            tool: "figure_preview_exact".into(),
            delay: Some(std::time::Duration::from_secs(130)),
        };
        super::invoke_mcp_app_server_tool(
            &server,
            "figure_preview_exact",
            &serde_json::json!({}),
            super::MCP_APP_TOOL_CALL_TIMEOUT,
        )
        .await
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(121)).await;
    assert!(!task.is_finished());
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn mcp_tool_named_like_a_builtin_is_aliased_not_dropped() {
    let router = axum::Router::new().route(
        "/",
        axum::routing::post(
            |axum::Json(request): axum::Json<serde_json::Value>| async move {
                let result = if request["method"] == "tools/list" {
                    serde_json::json!({"tools": [
                        {"name": "search", "description": "", "inputSchema": {"type": "object"}},
                        {"name": "write_note", "description": "", "inputSchema": {"type": "object"}}
                    ]})
                } else {
                    serde_json::json!({"protocolVersion": "2024-11-05", "capabilities": {},
                                       "serverInfo": {"name": "fixture", "version": "1"}})
                };
                axum::Json(
                    serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
                )
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = Arc::new(
        wisp_mcp::McpClient::connect_http_with_proxy(&url, &[], "none")
            .await
            .unwrap(),
    );
    let mut registry = wisp_tools::Registry::builtins();
    let names = super::register_mcp_with_approval(
        &mut registry,
        client.clone(),
        "bm",
        "Basic Memory",
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(names, ["Basic_Memory__search", "write_note"]);
    assert!(registry.get("Basic_Memory__search").unwrap().defer_schema());
    assert!(!registry.get("search").unwrap().defer_schema());

    // With the alias taken too, the report names the tool, the alias rule, and
    // where to resolve it instead of a bare name (#1639).
    let error =
        super::register_mcp_with_approval(&mut registry, client, "bm", "Basic Memory", false, None)
            .await
            .unwrap_err();
    assert!(
        error.starts_with("tool name collision: `search` — "),
        "{error}"
    );
    assert!(error.contains("`Basic_Memory__` alias"), "{error}");
    assert!(error.contains("Settings › Connections"), "{error}");
    service.abort();
}

#[tokio::test]
async fn bundled_connector_tools_keep_out_of_built_in_names() {
    let dir = std::env::temp_dir().join(format!("wisp_native_names_{}", uuid::Uuid::new_v4()));
    let store = wisp_store::Store::open(&dir.join("wisp.sqlite"))
        .await
        .unwrap();
    let mut registry = wisp_tools::Registry::builtins();
    registry.add(Box::new(crate::quick_actions::SearchModelsTool::new(store)));
    let bio = Arc::new(wisp_bio::NativeBio::new(&[]).unwrap());

    // #1639: Sanger's `search_models` used to lose to the built-in one.
    let mut wiring = super::ToolWiringResult::default();
    super::register_native_bio_tools(
        &mut registry,
        wisp_bio::tools_for_package(bio.clone(), "mcp_bio"),
        |domain| domain != "pubmed",
        &mut wiring,
    );
    assert!(wiring.errors.is_empty(), "{:?}", wiring.errors);
    assert!(wiring.added_tools.iter().any(|t| t == "search_cell_models"));
    assert!(!wiring
        .added_tools
        .iter()
        .any(|t| wisp_bio::domain_for_tool(t) == Some("pubmed")));
    assert!(registry
        .get("search_models")
        .unwrap()
        .schema()
        .function
        .description
        .contains("chat model profiles"));

    // A taken name keeps the first tool and reports both sources and the impact.
    let mut again = super::ToolWiringResult::default();
    super::register_native_bio_tools(
        &mut registry,
        wisp_bio::tools_for_package(bio, "mcp_cancer_models"),
        |_| true,
        &mut again,
    );
    assert!(again.added_tools.is_empty());
    let get_model = again
        .errors
        .iter()
        .find(|error| error.contains("`get_model`"))
        .unwrap();
    assert!(
        get_model.starts_with("tool name collision: "),
        "{get_model}"
    );
    assert!(
        get_model.contains("bundled connector Cancer Models (cancer-models)"),
        "{get_model}"
    );
    assert!(get_model.contains("safe to ignore"), "{get_model}");
}
