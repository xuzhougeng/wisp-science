use async_trait::async_trait;
use std::{
    collections::HashSet,
    path::Path,
    sync::{atomic::AtomicBool, Arc, Mutex},
};
use wisp_core::{
    agent_loop, AgentBudget, AgentDelegationRequest, AgentUsage, ContextManager, Output,
};
use wisp_llm::{Completion, LlmError, Message, Provider, StreamSink, ToolSchema};
use wisp_store::{ExecLog, Store};
use wisp_tools::{Approval, Registry};

pub(crate) struct NativeAgentRun {
    pub(crate) result: Result<String, String>,
    pub(crate) usage: AgentUsage,
    pub(crate) tool_errors: Vec<String>,
}

#[derive(Default)]
pub(crate) struct UsageTracker(Mutex<AgentUsage>);

impl UsageTracker {
    fn record(&self, completion: &Completion, budget: &AgentBudget) -> Result<(), LlmError> {
        let mut usage = self.0.lock().unwrap();
        usage.input_tokens = usage
            .input_tokens
            .saturating_add(completion.usage.input_tokens);
        usage.output_tokens = usage
            .output_tokens
            .saturating_add(completion.usage.output_tokens);
        usage.tool_calls = usage
            .tool_calls
            .saturating_add(completion.tool_calls.len() as u64);
        if let Some(reason) = budget_violation(&usage, budget) {
            return Err(LlmError::Config(reason));
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> AgentUsage {
        self.0.lock().unwrap().clone()
    }
}

struct BudgetedProvider<'a> {
    inner: &'a dyn Provider,
    budget: &'a AgentBudget,
    usage: Arc<UsageTracker>,
}

#[async_trait]
impl Provider for BudgetedProvider<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn max_output_tokens(&self) -> Option<u64> {
        self.inner.max_output_tokens()
    }

    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolSchema],
    ) -> wisp_llm::Result<Completion> {
        let completion = self.inner.complete(messages, tools).await?;
        self.usage.record(&completion, self.budget)?;
        Ok(completion)
    }

    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSchema],
        sink: &mut dyn StreamSink,
    ) -> wisp_llm::Result<Completion> {
        let completion = self.inner.stream(messages, tools, sink).await?;
        self.usage.record(&completion, self.budget)?;
        Ok(completion)
    }
}

struct NativeOutput<'a> {
    allowed_tools: HashSet<String>,
    messages: tokio::sync::mpsc::UnboundedSender<Message>,
    provenance: tokio::sync::mpsc::UnboundedSender<wisp_core::ProvenanceRecord>,
    /// Root frame id of the conversation tree that spawned this subagent, so
    /// sibling subagents and their parent are not foreign to each other when
    /// disambiguating concurrent workspace writes (#911).
    provenance_scope: String,
    confirmer: Option<Arc<dyn crate::workflow_approval::WorkflowConfirmer>>,
    cancel: &'a AtomicBool,
    tool_errors: Mutex<Vec<String>>,
}

impl Output for NativeOutput<'_> {
    fn confirm(&self, _message: &str) -> bool {
        false
    }
    fn confirm_async<'a>(&'a self, message: &'a str) -> wisp_core::OutputFuture<'a, bool> {
        Box::pin(async move { self.confirm_decision_async(message).await.approved() })
    }
    fn confirm_decision_async<'a>(
        &'a self,
        message: &'a str,
    ) -> wisp_core::OutputFuture<'a, wisp_tools::ConfirmDecision> {
        Box::pin(async move {
            let Some(confirmer) = &self.confirmer else {
                return wisp_tools::ConfirmDecision::Denied {
                    feedback: Some("No interactive Workflow approval host is available".into()),
                };
            };
            let confirmation = confirmer.confirm(message);
            tokio::pin!(confirmation);
            loop {
                tokio::select! {
                    decision=&mut confirmation=>return decision,
                    _=tokio::time::sleep(std::time::Duration::from_millis(100))=>{
                        if self.cancel.load(std::sync::atomic::Ordering::SeqCst) {return wisp_tools::ConfirmDecision::Denied {feedback:Some("Workflow cancelled".into())};}
                    }
                }
            }
        })
    }
    fn tool_result(&self, name: &str, ok: bool, content: &str, _duration: u64) {
        if !ok {
            self.tool_errors.lock().unwrap().push(format!(
                "{name}: {}",
                content.chars().take(1000).collect::<String>()
            ));
        }
    }

    fn approval_mode(&self, tool: &str) -> Approval {
        if self.allowed_tools.contains(tool) {
            Approval::Allow
        } else {
            Approval::Deny
        }
    }

    fn restrict_read_paths_to_project(&self) -> bool {
        true
    }

    fn on_message(&self, message: &Message) {
        let _ = self.messages.send(message.clone());
    }

    fn provenance(&self, record: &wisp_core::ProvenanceRecord) {
        let _ = self.provenance.send(record.clone());
    }

    fn provenance_scope(&self) -> Option<String> {
        Some(self.provenance_scope.clone())
    }

    fn preflight_shell(&self, _cmd: &str) -> Result<(), String> {
        Err("direct shell is not available to Native delegated Agents".into())
    }
}

/// Provenance scope of a conversation tree: its root frame id. A parent turn,
/// its delegated subagents, and a taken-over child frame all resolve to the
/// same scope, so their producing-tool windows are not foreign to each other
/// when disambiguating concurrent workspace writes (#911).
pub(crate) async fn conversation_scope(store: &Store, frame_id: &str) -> String {
    store
        .root_frame_id(frame_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| frame_id.to_string())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_native_agent(
    provider: &dyn Provider,
    vision_provider: Option<&dyn Provider>,
    store: &Store,
    project_id: &str,
    child_frame_id: &str,
    project_root: &Path,
    tools: &Registry,
    request: &AgentDelegationRequest,
    system: String,
    prompt: String,
    cancel: &AtomicBool,
    usage: Arc<UsageTracker>,
) -> anyhow::Result<NativeAgentRun> {
    let confirmer =
        crate::workflow_approval::for_node(store, project_id, child_frame_id, &request.spec.name)
            .await;
    run_native_agent_with_approval(
        provider,
        vision_provider,
        store,
        project_id,
        child_frame_id,
        project_root,
        tools,
        request,
        system,
        prompt,
        cancel,
        confirmer,
        usage,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_native_agent_with_approval(
    provider: &dyn Provider,
    vision_provider: Option<&dyn Provider>,
    store: &Store,
    project_id: &str,
    child_frame_id: &str,
    project_root: &Path,
    tools: &Registry,
    request: &AgentDelegationRequest,
    system: String,
    prompt: String,
    cancel: &AtomicBool,
    confirmer: Option<Arc<dyn crate::workflow_approval::WorkflowConfirmer>>,
    usage: Arc<UsageTracker>,
) -> anyhow::Result<NativeAgentRun> {
    let provenance_scope = conversation_scope(store, child_frame_id).await;
    let (message_tx, mut message_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let message_store = store.clone();
    let message_project_id = project_id.to_string();
    let message_frame_id = child_frame_id.to_string();
    let message_project_root = project_root.to_path_buf();
    let model = provider.model().to_string();
    let message_task = tokio::spawn(async move {
        let mut sequence = 0i64;
        while let Some(mut message) = message_rx.recv().await {
            if message.role == wisp_llm::Role::Assistant && message.model_name.is_none() {
                message.model_name = Some(model.clone());
            }
            sequence += 1;
            message_store
                .append_message(&message_frame_id, sequence, &message)
                .await?;
            if message.role == wisp_llm::Role::Assistant {
                crate::resource_refs::bind_new_message_resources(
                    &message_store,
                    &message_project_root,
                    &message_project_id,
                    &message_frame_id,
                    sequence,
                    &message.content.as_text(),
                )
                .await;
            }
        }
        anyhow::Ok(())
    });

    let (provenance_tx, mut provenance_rx) =
        tokio::sync::mpsc::unbounded_channel::<wisp_core::ProvenanceRecord>();
    let provenance_store = store.clone();
    let provenance_frame_id = child_frame_id.to_string();
    let provenance_root = project_root.to_path_buf();
    let provenance_task = tokio::spawn(async move {
        while let Some(record) = provenance_rx.recv().await {
            let files = wisp_runs::execution_outputs::measure_in_background(
                &provenance_root,
                &record.files_written,
                &record.files_read,
                &record.files_before,
            )
            .await;
            let env_hash = wisp_runs::execution_outputs::keep_environment(
                &provenance_store,
                record.environment.as_ref(),
            )
            .await;
            let log = ExecLog {
                id: uuid::Uuid::new_v4().to_string(),
                frame_id: provenance_frame_id.clone(),
                cell_index: provenance_store
                    .next_cell_index(&provenance_frame_id)
                    .await?,
                tool: record.tool,
                language: record.language,
                source: record.source,
                stdout: record.output,
                stderr: String::new(),
                exit_status: if record.success {
                    "ok".into()
                } else {
                    "error".into()
                },
                wall_s: None,
                files_written: record.files_written,
                files_read: record.files_read,
                env_hash,
            };
            provenance_store.insert_execution_log(&log).await?;
            wisp_runs::execution_outputs::keep(&provenance_store, &log.id, &files).await;
            wisp_runs::execution_outputs::keep_session(
                &provenance_store,
                &log.id,
                record.session.as_ref(),
            )
            .await;
        }
        anyhow::Ok(())
    });

    let output = NativeOutput {
        allowed_tools: tools.approval_names(),
        messages: message_tx,
        provenance: provenance_tx,
        provenance_scope,
        confirmer,
        cancel,
        tool_errors: Mutex::new(vec![]),
    };
    let vision_provider = vision_provider.map(|inner| BudgetedProvider {
        inner,
        budget: &request.spec.budget,
        usage: usage.clone(),
    });
    let provider = BudgetedProvider {
        inner: provider,
        budget: &request.spec.budget,
        usage: usage.clone(),
    };
    let max_context = request
        .spec
        .context_policy
        .max_tokens
        .or(request.spec.budget.max_tokens.filter(|limit| *limit > 0))
        .unwrap_or(32_000) as usize;
    let configured_max_iter = store
        .get_setting("max_iter")
        .await
        .ok()
        .flatten()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(crate::DEFAULT_MAX_ITER);
    let max_iterations = delegated_max_iterations(&request.spec.budget, configured_max_iter);
    let mut context = ContextManager::new(max_context.max(1));
    context.append_system(system);
    let run = agent_loop(
        &mut context,
        &provider,
        vision_provider
            .as_ref()
            .map(|provider| provider as &dyn Provider),
        tools,
        project_root,
        &output,
        &prompt,
        max_iterations,
        Some(cancel),
    )
    .await;
    let content = context
        .messages
        .iter()
        .rev()
        .find(|message| message.role == wisp_llm::Role::Assistant)
        .map(|message| message.content.as_text());
    let tool_errors = output.tool_errors.lock().unwrap().clone();
    drop(output);
    message_task.await??;
    provenance_task.await??;

    Ok(NativeAgentRun {
        result: run
            .map(|_| content.unwrap_or_default())
            .map_err(|error| error.to_string()),
        usage: usage.snapshot(),
        tool_errors,
    })
}

/// Model/tool rounds one delegated agent may run. A tool-call budget bounds
/// it. Without one, the user's "maximum agent iterations per turn" setting
/// applies, as it does to a conversation's own turns; 0 means unlimited. This
/// used to be a fixed 100 that no setting reached, so long delegated tasks
/// stopped there even though unbudgeted tasks are documented as unlimited and
/// the user had raised the setting (#1723).
fn delegated_max_iterations(budget: &AgentBudget, configured_max_iter: usize) -> usize {
    budget
        .max_tool_calls
        .filter(|limit| *limit > 0)
        .map(|limit| limit as usize + 1)
        .unwrap_or(configured_max_iter)
}

fn budget_violation(usage: &AgentUsage, budget: &AgentBudget) -> Option<String> {
    let total_tokens = usage.input_tokens.saturating_add(usage.output_tokens);
    if budget
        .max_tokens
        .is_some_and(|limit| total_tokens > u64::from(limit))
    {
        return Some(format!(
            "Agent exceeded its token budget ({total_tokens} tokens)"
        ));
    }
    if budget
        .max_tool_calls
        .is_some_and(|limit| usage.tool_calls > u64::from(limit))
    {
        return Some(format!(
            "Agent exceeded its tool-call budget ({} calls)",
            usage.tool_calls
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, path::PathBuf, sync::atomic::Ordering};
    use wisp_llm::{FunctionCall, ToolCall, Usage};
    use wisp_tools::{Tool, ToolEnv, ToolResult};

    struct SequenceProvider {
        completions: Mutex<VecDeque<Completion>>,
        schemas: Mutex<Vec<Vec<String>>>,
    }

    impl SequenceProvider {
        fn new(completions: Vec<Completion>) -> Self {
            Self {
                completions: Mutex::new(completions.into()),
                schemas: Mutex::new(Vec::new()),
            }
        }

        fn pop(&self, tools: &[ToolSchema]) -> wisp_llm::Result<Completion> {
            self.schemas.lock().unwrap().push(
                tools
                    .iter()
                    .map(|schema| schema.function.name.clone())
                    .collect(),
            );
            self.completions
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| LlmError::Config("fake provider ran out of completions".into()))
        }
    }

    #[async_trait]
    impl Provider for SequenceProvider {
        fn name(&self) -> &str {
            "sequence"
        }

        fn model(&self) -> &str {
            "sequence-model"
        }

        async fn complete(
            &self,
            _messages: &[Message],
            tools: &[ToolSchema],
        ) -> wisp_llm::Result<Completion> {
            self.pop(tools)
        }

        async fn stream(
            &self,
            _messages: &[Message],
            tools: &[ToolSchema],
            _sink: &mut dyn StreamSink,
        ) -> wisp_llm::Result<Completion> {
            self.pop(tools)
        }
    }

    struct BlockingProvider;

    #[async_trait]
    impl Provider for BlockingProvider {
        fn name(&self) -> &str {
            "blocking"
        }

        fn model(&self) -> &str {
            "blocking-model"
        }

        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolSchema],
        ) -> wisp_llm::Result<Completion> {
            Err(LlmError::Config("complete should not be called".into()))
        }

        async fn stream(
            &self,
            _messages: &[Message],
            _tools: &[ToolSchema],
            sink: &mut dyn StreamSink,
        ) -> wisp_llm::Result<Completion> {
            loop {
                if sink.is_cancelled() {
                    return Err(LlmError::Config("stream cancelled".into()));
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
    }

    struct DeferredLiteratureTool;

    #[async_trait]
    impl Tool for DeferredLiteratureTool {
        fn name(&self) -> &str {
            "pubmed_search_articles"
        }

        fn schema(&self) -> ToolSchema {
            ToolSchema::new(
                self.name(),
                "Search PubMed articles by biomedical keywords.",
                serde_json::json!({
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }),
            )
        }

        fn defer_schema(&self) -> bool {
            true
        }

        fn read_only(&self) -> bool {
            true
        }

        async fn run(&self, args: &serde_json::Value, _env: &dyn ToolEnv) -> ToolResult {
            ToolResult::ok(format!("searched {}", args["query"]))
        }
    }

    fn completion(content: &str, tool_calls: Vec<ToolCall>, input: u64, output: u64) -> Completion {
        Completion {
            content: content.into(),
            reasoning: None,
            finish_reason: Some(if tool_calls.is_empty() {
                "stop".into()
            } else {
                "tool_calls".into()
            }),
            tool_calls,
            usage: Usage {
                input_tokens: input,
                output_tokens: output,
                reasoning_tokens: 0,
                cached_input_tokens: 0,
            },
        }
    }

    fn tool_call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: args.to_string(),
            },
        }
    }

    fn request(max_tokens: u32, max_tool_calls: u32) -> AgentDelegationRequest {
        AgentDelegationRequest {
            request_id: "request-1".into(),
            workflow_id: "workflow-1".into(),
            step_id: "step-1".into(),
            spec: serde_json::from_value(serde_json::json!({
                "agent_id": "child-agent",
                "name": "Child Agent",
                "goal": "Complete the test task",
                "role": "analyst",
                "backend": "local",
                "prompt_template": "Work independently.",
                "permissions": {
                    "tools": ["read", "write"],
                    "paths": ["project://**"],
                    "write": true
                },
                "context_policy": {"max_tokens": 32000},
                "budget": {
                    "max_tokens": max_tokens,
                    "max_tool_calls": max_tool_calls
                }
            }))
            .unwrap(),
            input: serde_json::json!({}),
            lineage: None,
        }
    }

    async fn fixture() -> (Store, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "wisp_native_agent_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let workspace = base.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = Store::open(&base.join("db/store.sqlite")).await.unwrap();
        store
            .create_project("project", "Project", &workspace.to_string_lossy())
            .await
            .unwrap();
        store
            .create_frame("child", "project", "Child Agent", "sequence-model")
            .await
            .unwrap();
        (store, base, workspace)
    }

    async fn run_sequence(
        provider: &SequenceProvider,
        store: &Store,
        workspace: &Path,
        tools: &Registry,
        request: &AgentDelegationRequest,
    ) -> NativeAgentRun {
        run_native_agent(
            provider,
            None,
            store,
            "project",
            "child",
            workspace,
            tools,
            request,
            "Test system prompt".into(),
            "Test user prompt".into(),
            &AtomicBool::new(false),
            Arc::new(UsageTracker::default()),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn conversation_scope_resolves_to_the_root_frame() {
        let (store, base, _workspace) = fixture().await;
        store
            .create_child_frame("grandchild", "child", "project", "Sub", "m")
            .await
            .unwrap();

        assert_eq!(conversation_scope(&store, "child").await, "child");
        assert_eq!(conversation_scope(&store, "grandchild").await, "child");
        // Unknown frames fall back to themselves (still a stable scope).
        assert_eq!(conversation_scope(&store, "missing").await, "missing");
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn delegated_iterations_follow_the_setting_unless_a_tool_budget_bounds_them() {
        let unbudgeted = AgentBudget::default();
        assert_eq!(delegated_max_iterations(&unbudgeted, 100), 100);
        assert_eq!(delegated_max_iterations(&unbudgeted, 500), 500);
        // 0 is the setting's "unlimited" and stays unlimited for the agent loop.
        assert_eq!(delegated_max_iterations(&unbudgeted, 0), 0);
        let zero = AgentBudget {
            max_tool_calls: Some(0),
            ..AgentBudget::default()
        };
        assert_eq!(delegated_max_iterations(&zero, 500), 500);
        // A tool-call budget wins in both directions: one round per call plus
        // the round that writes the answer.
        let budgeted = AgentBudget {
            max_tool_calls: Some(10),
            ..AgentBudget::default()
        };
        assert_eq!(delegated_max_iterations(&budgeted, 500), 11);
        assert_eq!(delegated_max_iterations(&budgeted, 0), 11);
        assert_eq!(delegated_max_iterations(&budgeted, 3), 11);
    }

    #[tokio::test]
    async fn unbudgeted_native_agent_stops_at_the_configured_iteration_limit() {
        let (store, base, workspace) = fixture().await;
        std::fs::write(workspace.join("evidence.txt"), "verified evidence").unwrap();
        store.set_setting("max_iter", "1").await.unwrap();
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-read",
                    "read",
                    serde_json::json!({"path": "evidence.txt"}),
                )],
                11,
                3,
            ),
            completion("Stopped at the limit after one read.", vec![], 7, 2),
        ]);
        let tools = Registry::builtins().filtered(&["read".into()]);
        let mut unbudgeted = request(100, 4);
        unbudgeted.spec.budget = AgentBudget::default();

        let run = run_sequence(&provider, &store, &workspace, &tools, &unbudgeted).await;

        // One round with tools, then the tool-free summary the loop asks for at
        // the limit. With the old fixed 100 the second request still had tools.
        assert_eq!(
            *provider.schemas.lock().unwrap(),
            vec![vec!["read".to_string()], Vec::<String>::new()]
        );
        assert_eq!(run.result.unwrap(), "Stopped at the limit after one read.");
        assert_eq!(run.usage.tool_calls, 1);
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_sees_only_granted_tools_and_persists_messages() {
        let (store, base, workspace) = fixture().await;
        std::fs::write(workspace.join("evidence.txt"), "verified evidence").unwrap();
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-read",
                    "read",
                    serde_json::json!({"path": "evidence.txt"}),
                )],
                11,
                3,
            ),
            completion(r#"{"summary":"done"}"#, vec![], 7, 2),
        ]);
        let tools = Registry::builtins().filtered(&["read".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 4)).await;

        assert_eq!(run.result.unwrap(), r#"{"summary":"done"}"#);
        assert_eq!(run.usage.input_tokens, 18);
        assert_eq!(run.usage.output_tokens, 5);
        assert_eq!(run.usage.tool_calls, 1);
        assert!(provider
            .schemas
            .lock()
            .unwrap()
            .iter()
            .all(|schemas| schemas == &["read"]));
        let messages = store.load_messages("child").await.unwrap();
        assert_eq!(messages.len(), 4);
        assert!(messages.iter().any(|message| {
            message.role == wisp_llm::Role::Tool
                && message.content.as_text().contains("verified evidence")
        }));
        assert!(messages
            .iter()
            .filter(|message| message.role == wisp_llm::Role::Assistant)
            .all(|message| message.model_name.as_deref() == Some("sequence-model")));
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_can_discover_and_call_granted_deferred_mcp_tools() {
        let (store, base, workspace) = fixture().await;
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-search",
                    "search_mcp_tools",
                    serde_json::json!({"query": "pubmed"}),
                )],
                1,
                1,
            ),
            completion(
                "",
                vec![tool_call(
                    "call-pubmed",
                    "use_mcp_tool",
                    serde_json::json!({
                        "tool_name": "pubmed_search_articles",
                        "tool_input": {"query": "cancer"}
                    }),
                )],
                1,
                1,
            ),
            completion("done", vec![], 1, 1),
        ]);
        let mut tools = Registry::builtins().filtered(&[]);
        tools.add(Box::new(DeferredLiteratureTool));

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 4)).await;

        assert_eq!(run.result.unwrap(), "done");
        assert!(provider.schemas.lock().unwrap().iter().all(|schemas| {
            schemas == &["search_mcp_tools".to_string(), "use_mcp_tool".to_string()]
        }));
        let messages = store.load_messages("child").await.unwrap();
        let tool_results = messages
            .iter()
            .filter(|message| message.role == wisp_llm::Role::Tool)
            .map(|message| message.content.as_text())
            .collect::<Vec<_>>();
        assert!(tool_results
            .iter()
            .any(|result| result.contains("pubmed_search_articles")));
        assert!(tool_results
            .iter()
            .any(|result| result.contains("searched \"cancer\"")));
        assert!(!tool_results
            .iter()
            .any(|result| result.contains("blocked by the approval policy")));
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_child_file_links_become_durable_artifact_references() {
        let (store, base, workspace) = fixture().await;
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-write",
                    "write",
                    serde_json::json!({
                        "path": "report.md",
                        "content": "durable report"
                    }),
                )],
                1,
                1,
            ),
            completion(
                r#"{"summary":"Created [report](report.md)","files_changed":["report.md"],"diff_summary":"created report","artifacts":[],"evidence":[],"tests":[],"risks":[]}"#,
                vec![],
                1,
                1,
            ),
        ]);
        let tools = Registry::builtins().filtered(&["write".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 4)).await;

        assert!(run.result.is_ok(), "{:?}", run.result);
        let artifacts = store.list_artifacts("child").await.unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].1, "report.md");
        assert!(artifacts[0].3.contains(".wisp/artifacts/sha256"));
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_cannot_call_an_ungranted_tool() {
        let (store, base, workspace) = fixture().await;
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-write",
                    "write",
                    serde_json::json!({"path": "blocked.txt", "content": "no"}),
                )],
                1,
                1,
            ),
            completion("done", vec![], 1, 1),
        ]);
        let tools = Registry::builtins().filtered(&["read".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 4)).await;

        assert!(run.result.is_ok());
        assert!(!workspace.join("blocked.txt").exists());
        let messages = store.load_messages("child").await.unwrap();
        assert!(messages.iter().any(|message| {
            message.role == wisp_llm::Role::Tool
                && message.content.as_text().contains("unknown tool 'write'")
        }));
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_read_scope_rejects_parent_escape() {
        let (store, base, workspace) = fixture().await;
        std::fs::write(base.join("outside.txt"), "secret").unwrap();
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-read",
                    "read",
                    serde_json::json!({"path": "../outside.txt"}),
                )],
                1,
                1,
            ),
            completion("done", vec![], 1, 1),
        ]);
        let tools = Registry::builtins().filtered(&["read".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 4)).await;

        assert!(run.result.is_ok());
        let messages = store.load_messages("child").await.unwrap();
        assert!(messages.iter().any(|message| {
            message.role == wisp_llm::Role::Tool
                && message.content.as_text().contains("outside project root")
        }));
        assert!(!messages
            .iter()
            .any(|message| message.content.as_text().contains("secret")));
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_writes_without_acp_and_persists_provenance() {
        let (store, base, workspace) = fixture().await;
        let provider = SequenceProvider::new(vec![
            completion(
                "",
                vec![tool_call(
                    "call-write",
                    "write",
                    serde_json::json!({"path": "result.txt", "content": "native output"}),
                )],
                1,
                1,
            ),
            completion("done", vec![], 1, 1),
        ]);
        let tools = Registry::builtins().filtered(&["write".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 4)).await;

        assert!(run.result.is_ok());
        assert_eq!(
            std::fs::read_to_string(workspace.join("result.txt")).unwrap(),
            "native output"
        );
        let provenance = store
            .find_provenance_by_path("child", "result.txt")
            .await
            .unwrap()
            .expect("Native write should be auditable without an ACP session");
        assert_eq!(provenance.tool, "write");
        assert_eq!(provenance.source, "result.txt");
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_stops_before_tools_when_completion_exceeds_budget() {
        let (store, base, workspace) = fixture().await;
        let provider = SequenceProvider::new(vec![completion(
            "",
            vec![tool_call(
                "call-write",
                "write",
                serde_json::json!({"path": "over-budget.txt", "content": "no"}),
            )],
            8,
            5,
        )]);
        let tools = Registry::builtins().filtered(&["write".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(10, 4)).await;

        assert!(run
            .result
            .unwrap_err()
            .contains("exceeded its token budget"));
        assert_eq!(run.usage.input_tokens, 8);
        assert_eq!(run.usage.output_tokens, 5);
        assert_eq!(run.usage.tool_calls, 1);
        assert!(!workspace.join("over-budget.txt").exists());
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_stops_before_tools_when_call_count_exceeds_budget() {
        let (store, base, workspace) = fixture().await;
        let provider = SequenceProvider::new(vec![completion(
            "",
            vec![
                tool_call(
                    "call-write-1",
                    "write",
                    serde_json::json!({"path": "first.txt", "content": "no"}),
                ),
                tool_call(
                    "call-write-2",
                    "write",
                    serde_json::json!({"path": "second.txt", "content": "no"}),
                ),
            ],
            1,
            1,
        )]);
        let tools = Registry::builtins().filtered(&["write".into()]);

        let run = run_sequence(&provider, &store, &workspace, &tools, &request(100, 1)).await;

        assert!(run
            .result
            .unwrap_err()
            .contains("exceeded its tool-call budget"));
        assert_eq!(run.usage.tool_calls, 2);
        assert!(!workspace.join("first.txt").exists());
        assert!(!workspace.join("second.txt").exists());
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn native_agent_stream_honors_targeted_cancellation() {
        let (store, base, workspace) = fixture().await;
        let provider = BlockingProvider;
        let tools = Registry::builtins().filtered(&["read".into()]);
        let request = request(100, 4);
        let cancel = Arc::new(AtomicBool::new(false));
        let running = run_native_agent(
            &provider,
            None,
            &store,
            "project",
            "child",
            &workspace,
            &tools,
            &request,
            "Test system prompt".into(),
            "Test user prompt".into(),
            cancel.as_ref(),
            Arc::new(UsageTracker::default()),
        );
        let stop = async {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            cancel.store(true, Ordering::SeqCst);
        };

        let (run, ()) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(running, stop)
        })
        .await
        .expect("targeted cancellation should stop the Native Agent promptly");

        assert!(run.unwrap().result.unwrap_err().contains("stopped by user"));
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }
    struct PausingAfterReadProvider {
        read_requested: AtomicBool,
        waiting: tokio::sync::Notify,
    }

    #[async_trait]
    impl Provider for PausingAfterReadProvider {
        fn name(&self) -> &str {
            "pausing"
        }
        fn model(&self) -> &str {
            "pausing-model"
        }
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolSchema],
        ) -> wisp_llm::Result<Completion> {
            Err(LlmError::Config(
                "unexpected compaction in short fixture".into(),
            ))
        }
        async fn stream(
            &self,
            _messages: &[Message],
            _tools: &[ToolSchema],
            _sink: &mut dyn StreamSink,
        ) -> wisp_llm::Result<Completion> {
            if !self.read_requested.swap(true, Ordering::SeqCst) {
                return Ok(completion(
                    "",
                    vec![tool_call(
                        "read",
                        "read",
                        serde_json::json!({"path": "evidence.txt"}),
                    )],
                    100,
                    12,
                ));
            }
            self.waiting.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn dropping_native_execution_retains_usage_from_completed_requests() {
        let (store, base, workspace) = fixture().await;
        std::fs::write(workspace.join("evidence.txt"), "evidence").unwrap();
        let provider = PausingAfterReadProvider {
            read_requested: AtomicBool::new(false),
            waiting: tokio::sync::Notify::new(),
        };
        let tools = Registry::builtins().filtered(&["read".into()]);
        let request = request(1_000, 10);
        let cancel = AtomicBool::new(false);
        let usage = Arc::new(UsageTracker::default());
        {
            let running = run_native_agent(
                &provider,
                None,
                &store,
                "project",
                "child",
                &workspace,
                &tools,
                &request,
                "Test system prompt".into(),
                "Read the evidence".into(),
                &cancel,
                usage.clone(),
            );
            tokio::pin!(running);
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                tokio::select! {
                    result = &mut running => panic!("execution ended before interruption: {:?}", result.err()),
                    _ = provider.waiting.notified() => {}
                }
            }).await.expect("the fake provider should reach its second request");
            // Dropping the future here is how the scheduler enforces a deadline.
        }
        let recorded = usage.snapshot();
        assert_eq!(recorded.input_tokens, 100);
        assert_eq!(recorded.output_tokens, 12);
        assert_eq!(recorded.tool_calls, 1);
        drop(store);
        std::fs::remove_dir_all(base).ok();
    }

    struct GuardedTool(Arc<AtomicBool>);
    #[async_trait]
    impl Tool for GuardedTool {
        fn name(&self) -> &str {
            "guarded"
        }
        fn schema(&self) -> ToolSchema {
            ToolSchema::new(
                "guarded",
                "A tool requiring an explicit node decision",
                serde_json::json!({"type":"object"}),
            )
        }
        fn minimum_approval(&self) -> Approval {
            Approval::Ask
        }
        async fn run(&self, _args: &serde_json::Value, _env: &dyn ToolEnv) -> ToolResult {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            ToolResult::ok("executed")
        }
    }
    struct TestConfirmer {
        approve: bool,
        messages: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl crate::workflow_approval::WorkflowConfirmer for TestConfirmer {
        async fn confirm(&self, message: &str) -> wisp_tools::ConfirmDecision {
            self.messages.lock().unwrap().push(message.into());
            if self.approve {
                wisp_tools::ConfirmDecision::Approved
            } else {
                wisp_tools::ConfirmDecision::Denied {
                    feedback: Some("declined by test host".into()),
                }
            }
        }
    }
    #[tokio::test]
    async fn native_workflow_tool_confirmation_reaches_host_and_respects_denial() {
        for approve in [false, true] {
            let (store, base, workspace) = fixture().await;
            let ran = Arc::new(AtomicBool::new(false));
            let mut tools = Registry::builtins();
            tools.add(Box::new(GuardedTool(ran.clone())));
            let tools = tools.filtered(&["guarded".into()]);
            let provider = SequenceProvider::new(vec![
                completion(
                    "",
                    vec![tool_call("call", "guarded", serde_json::json!({}))],
                    1,
                    1,
                ),
                completion("{}", vec![], 1, 1),
            ]);
            let confirmer = Arc::new(TestConfirmer {
                approve,
                messages: Mutex::new(vec![]),
            });
            let output = run_native_agent_with_approval(
                &provider,
                None,
                &store,
                "project",
                "child",
                &workspace,
                &tools,
                &request(100, 5),
                "Execute only the assigned node".into(),
                "test".into(),
                &AtomicBool::new(false),
                Some(confirmer.clone()),
                Arc::new(UsageTracker::default()),
            )
            .await
            .unwrap();
            assert_eq!(ran.load(std::sync::atomic::Ordering::SeqCst), approve);
            assert_eq!(confirmer.messages.lock().unwrap().len(), 1);
            assert_eq!(output.tool_errors.is_empty(), approve);
            drop(store);
            let _ = std::fs::remove_dir_all(base);
        }
    }
}
