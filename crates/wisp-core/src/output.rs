//! UI/CLI output abstraction. The agent loop drives this; the headless CLI
//! prints to the terminal and the Tauri host forwards each call as an event.
//!
//! All methods take `&self` so a single shared `Output` can be borrowed by the
//! tool environment and the stream sink simultaneously. Interactive state
//! (confirmation prompts) is guarded with interior mutability in impls.

use serde_json::Value;
use std::future::Future;
use std::pin::Pin;

/// Object-safe async hook used by interactive outputs. Most headless outputs
/// keep the synchronous defaults below; desktop outputs return a future that
/// yields while the UI sends its decision back.
pub type OutputFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Where an in-turn model request recovery stands (#1641).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamRecoveryPhase {
    /// The request failed recoverably; the loop waits `retry_in` before
    /// sending it again. Partial output from the failed attempt is discarded.
    Waiting,
    /// The backoff elapsed; the request is being rebuilt and resent.
    Reconnecting,
    /// A resent request completed. The turn continues from where the confirmed
    /// context left off.
    Recovered,
}

impl StreamRecoveryPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Reconnecting => "reconnecting",
            Self::Recovered => "recovered",
        }
    }
}

/// Which failure a recovery answers. The two kinds draw on separate budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamRecoveryKind {
    /// The provider rejected the request before or instead of answering
    /// (rate limit, overload, 5xx): the long request-retry backoff.
    Request,
    /// The response started and was cut before its end marker (SSE EOF,
    /// transfer error, idle timeout): the short reconnect backoff.
    Stream,
}

impl StreamRecoveryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Stream => "stream",
        }
    }
}

/// One step of recovering a model request inside the running turn. Emitted
/// through [`Output::stream_recovery`] so hosts can show a live, cancellable
/// state instead of a terminal error card, and so transcript replay can drop
/// the failed attempt's partial output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamRecovery {
    pub phase: StreamRecoveryPhase,
    pub kind: StreamRecoveryKind,
    /// 1-based reconnect this event belongs to, within its kind's budget.
    pub attempt: usize,
    pub max_attempts: usize,
    /// Backoff before the next request (`Waiting` only; zero otherwise).
    pub retry_in: std::time::Duration,
    /// The failure being recovered, as shown to the user.
    pub error: String,
    /// Bytes of assistant text the failed attempt had already streamed. The
    /// host must remove exactly this tail from its live draft: it is not part
    /// of the answer and never enters the model context.
    pub discarded_text_bytes: usize,
    /// Same for streamed reasoning.
    pub discarded_reasoning_bytes: usize,
}

/// Length of a live `draft` once the `discarded` bytes a failed attempt
/// streamed into it ([`StreamRecovery::discarded_text_bytes`] or
/// [`StreamRecovery::discarded_reasoning_bytes`]) are taken off its end.
/// The deltas were appended whole, so the boundary is exact unless the
/// counts drifted; snapping to a char boundary keeps `truncate` from
/// panicking then. Every host that shows a draft drops it the same way.
pub fn kept_draft_len(draft: &str, discarded: usize) -> usize {
    let mut keep = draft.len().saturating_sub(discarded);
    while keep > 0 && !draft.is_char_boundary(keep) {
        keep -= 1;
    }
    keep
}

pub trait Output: Send + Sync {
    fn assistant_text(&self, _delta: &str) {}
    fn reasoning(&self, _delta: &str) {}
    fn tool_call(&self, _name: &str, _preview: &str) {}
    fn tool_result(&self, _name: &str, _ok: bool, _content: &str, _duration_ms: u64) {}
    fn usage(
        &self,
        _round: usize,
        _input: u64,
        _output: u64,
        _reasoning: u64,
        _cached: u64,
        _ctx_tokens: usize,
        _max_context: usize,
        _context_usage: crate::ContextUsage,
    ) {
    }
    fn compaction(&self, _before: usize, _after: usize, _strategy: &str) {}
    fn compaction_started(&self, _strategy: &str) {}
    /// A model request failed recoverably and the loop is retrying it inside
    /// this turn (#1641). The turn is not over: tool results already in the
    /// context stay, and `Stop` cancels the wait. Default: no-op.
    fn stream_recovery(&self, _recovery: &StreamRecovery) {}
    /// Fired once when the context estimate crosses the warning threshold and
    /// automatic compaction is disabled or could not bring it back under.
    fn context_warning(&self, _ctx_tokens: usize, _max_context: usize) {}
    fn diff(&self, _path: &str, _old: &str, _new: &str) {}
    fn file_changed(&self, _path: &str) {}
    fn stdout_chunk(&self, _chunk: &str) {}
    fn tool_presentation(
        &self,
        _kind: &str,
        _payload: &Value,
        _server: Option<std::sync::Arc<dyn wisp_tools::McpAppServer>>,
    ) {
    }
    /// Blocking confirmation prompt for destructive actions.
    fn confirm(&self, _message: &str) -> bool {
        true
    }
    /// Confirmation prompt that can carry rejection feedback.
    fn confirm_decision(&self, message: &str) -> wisp_tools::ConfirmDecision {
        if self.confirm(message) {
            wisp_tools::ConfirmDecision::Approved
        } else {
            wisp_tools::ConfirmDecision::Denied { feedback: None }
        }
    }
    /// Async confirmation path used by [`ToolEnvAdapter`]. The default bridges
    /// existing CLI/test outputs to their synchronous implementation; GUI
    /// hosts should override it so waiting never blocks their command runtime.
    fn confirm_async<'a>(&'a self, message: &'a str) -> OutputFuture<'a, bool> {
        Box::pin(async move { self.confirm(message) })
    }
    /// A user choice that a host's general permission switch cannot answer.
    fn confirm_explicit_async<'a>(&'a self, message: &'a str) -> OutputFuture<'a, bool> {
        self.confirm_async(message)
    }
    /// Async variant carrying rejection feedback.
    fn confirm_decision_async<'a>(
        &'a self,
        message: &'a str,
    ) -> OutputFuture<'a, wisp_tools::ConfirmDecision> {
        Box::pin(async move { self.confirm_decision(message) })
    }
    /// Approval mode for a tool about to run. Default `Allow` preserves the old
    /// auto-run behaviour; the Tauri host overrides it from its saved policy.
    fn approval_mode(&self, _tool: &str) -> wisp_tools::Approval {
        wisp_tools::Approval::Allow
    }
    /// Desktop hosts can coordinate project resources across conversations.
    /// The default keeps CLI and test execution independent.
    fn acquire_tool_resources<'a>(
        &'a self,
        _tool: &'a str,
        _args: &'a Value,
    ) -> OutputFuture<'a, Result<Option<wisp_tools::ToolResourceLease>, String>> {
        Box::pin(async { Ok(None) })
    }
    /// User hooks before a model-requested tool call, ahead of approvals.
    fn pre_tool_use<'a>(
        &'a self,
        _tool: &'a str,
        _args: &'a Value,
    ) -> OutputFuture<'a, PreToolDecision> {
        Box::pin(async { PreToolDecision::Continue })
    }
    /// User hooks after a tool call. `Some(feedback)` is appended to the
    /// result the model sees.
    fn post_tool_use<'a>(
        &'a self,
        _tool: &'a str,
        _args: &'a Value,
        _result: &'a wisp_tools::ToolResult,
    ) -> OutputFuture<'a, Option<String>> {
        Box::pin(async { None })
    }
    /// Whether this conversation bypasses approval prompts. Explicit blocks
    /// and the tool registry's plan-mode gate remain authoritative.
    fn approval_bypass(&self) -> bool {
        false
    }
    /// When true, mutating tools require Ask even if the host policy is Allow
    /// and even if [`Self::approval_bypass`] is set. Used for unattended IM
    /// turns that share the desktop approval UI.
    fn force_ask_mutations(&self) -> bool {
        false
    }
    /// See [`wisp_tools::ToolEnv::unattended_tools`].
    fn unattended_tools(&self) -> Option<&'static [&'static str]> {
        None
    }
    fn restrict_read_paths_to_project(&self) -> bool {
        false
    }
    /// True when the approval scope is "full" — dangerous shell commands skip
    /// their confirm prompt. Default `false`; the Tauri host overrides it.
    fn danger_auto_approve(&self) -> bool {
        false
    }
    /// True while the session is in plan mode, so the tool registry refuses
    /// everything outside its read-only set. Default `false`.
    fn plan_mode(&self) -> bool {
        false
    }
    /// True when project state is temporarily frozen but the conversation may
    /// continue with read-only tools.
    fn project_write_locked(&self) -> bool {
        false
    }
    /// Fired once per message appended to the context during a turn (user,
    /// assistant, tool). Lets the host persist incrementally so a crash or a
    /// mid-turn "new session" doesn't lose the whole turn. Default: no-op.
    fn on_message(&self, _msg: &wisp_llm::Message) {}
    /// Preserve the host's guidance identity when it becomes a user message.
    fn on_guidance_message(&self, _id: u64, msg: &wisp_llm::Message) {
        self.on_message(msg);
    }
    /// Fired once per producing tool call that wrote ≥1 file, with the code,
    /// result text, and diffed inputs/outputs. Default: no-op (CLI ignores it).
    fn provenance(&self, _rec: &crate::provenance::ProvenanceRecord) {}
    fn collect_runtime_packages(&self) -> bool {
        false
    }
    /// Opaque identity of the conversation tree this loop belongs to (a root
    /// frame id). Producing-tool windows of the same scope — one conversation
    /// and its subagents — are not foreign to each other when disambiguating
    /// concurrent writes (#911). Default `None`: every other window is foreign.
    fn provenance_scope(&self) -> Option<String> {
        None
    }
    /// Host-owned id of the in-flight user-visible turn. Default `None`.
    fn turn_id(&self) -> Option<&str> {
        None
    }
    /// Conversation frame this loop belongs to. Default `None`.
    fn frame_id(&self) -> Option<&str> {
        None
    }
    /// Host-owned project this loop belongs to. Default `None`.
    fn project_id(&self) -> Option<&str> {
        None
    }
    /// Hard host-owned boundary checked before free-form source reaches a
    /// local shell or language runtime.
    fn preflight_local_execution(&self, _source: &str) -> Result<(), String> {
        Ok(())
    }
    /// Optional shell preflight (e.g. block free-form SSH after a prior failure).
    fn preflight_shell(&self, _cmd: &str) -> Result<(), String> {
        Ok(())
    }
    /// Optional shell postflight so the host can open an SSH connectivity gate.
    fn note_shell_outcome(&self, _cmd: &str, _success: bool, _detail: &str) {}
}

/// What user hooks decided before a tool call. Hooks can only tighten the
/// approval policy: no decision skips a prompt or lifts a `Deny`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreToolDecision {
    Continue,
    /// Treat this call as if its approval were `Ask` (Full Permission and
    /// `Deny` still win, as for a per-tool `Ask`).
    Ask,
    /// Skip the call; the reason is the model's result.
    Block(String),
}

/// A silent output for tests / non-interactive runs that auto-approves.
pub struct NullOutput;
impl Output for NullOutput {}

/// Adapter exposing `Output` as a `wisp_tools::ToolEnv`.
pub struct ToolEnvAdapter<'a> {
    root: std::path::PathBuf,
    out: &'a dyn Output,
    cancel: Option<&'a std::sync::atomic::AtomicBool>,
    /// Mid-turn guidance queue (`GuidanceQueue`). Typed as the mutex so this
    /// module does not depend on `agent`.
    guidance: Option<&'a std::sync::Mutex<Vec<(u64, String)>>>,
    /// Kernel-reported writes for the in-flight tool call.
    ///
    /// Tool calls within one agent loop run strictly sequentially, so
    /// drain-per-call is race-free; parallel subagent loops each construct
    /// their own adapter, so reports cannot cross loops. The buffer must be
    /// drained unconditionally after every tool call so a stale report can
    /// never leak into the next call's record.
    reported_writes: std::sync::Mutex<Vec<String>>,
    environment: std::sync::Mutex<Option<wisp_dto::ProvEnv>>,
    /// A PreToolUse hook asked for approval of the in-flight call.
    hook_ask: std::sync::atomic::AtomicBool,
    /// How long the in-flight call has waited for the user to answer an
    /// approval, in milliseconds: a call's duration is the time it ran, not
    /// the time the card stood unanswered.
    waiting_ms: std::sync::atomic::AtomicU64,
}

impl<'a> ToolEnvAdapter<'a> {
    async fn cancelled(&self) {
        let Some(cancel) = self.cancel else {
            return std::future::pending().await;
        };
        while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    pub fn new(root: std::path::PathBuf, out: &'a dyn Output) -> Self {
        Self {
            root,
            out,
            cancel: None,
            guidance: None,
            reported_writes: std::sync::Mutex::new(Vec::new()),
            environment: Default::default(),
            hook_ask: Default::default(),
            waiting_ms: Default::default(),
        }
    }
    /// Like `new`, but tools can poll `is_cancelled()` to stop mid-execution.
    pub fn with_cancel(
        root: std::path::PathBuf,
        out: &'a dyn Output,
        cancel: &'a std::sync::atomic::AtomicBool,
    ) -> Self {
        Self {
            root,
            out,
            cancel: Some(cancel),
            guidance: None,
            reported_writes: std::sync::Mutex::new(Vec::new()),
            environment: Default::default(),
            hook_ask: Default::default(),
            waiting_ms: Default::default(),
        }
    }
    /// A PreToolUse hook answered `ask` for the next call; the agent loop
    /// clears it after the call.
    pub(crate) fn set_hook_ask(&self, ask: bool) {
        self.hook_ask
            .store(ask, std::sync::atomic::Ordering::Relaxed);
    }
    /// Drain the time the current tool call waited for approvals. Drained
    /// after every call, so one call's wait never counts against the next.
    pub(crate) fn take_waiting(&self) -> std::time::Duration {
        std::time::Duration::from_millis(
            self.waiting_ms
                .swap(0, std::sync::atomic::Ordering::Relaxed),
        )
    }
    /// Awaits an approval, adding the wait to the call's waiting time.
    async fn waited<T>(&self, answer: impl std::future::Future<Output = T>) -> T {
        let asked = tokio::time::Instant::now();
        let answer = answer.await;
        let waited = u64::try_from(asked.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.waiting_ms
            .fetch_add(waited, std::sync::atomic::Ordering::Relaxed);
        answer
    }
    /// Drain kernel-reported writes accumulated during the current tool call.
    pub(crate) fn take_reported_writes(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .reported_writes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }
    pub(crate) fn take_environment(&self) -> Option<wisp_dto::ProvEnv> {
        self.environment
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
    }
    /// Let long-running tools see that the host has queued mid-turn guidance
    /// without draining it. The agent loop still injects at the iteration
    /// boundary.
    pub fn with_guidance(mut self, queue: &'a std::sync::Mutex<Vec<(u64, String)>>) -> Self {
        self.guidance = Some(queue);
        self
    }
}

#[async_trait::async_trait]
impl<'a> wisp_tools::ToolEnv for ToolEnvAdapter<'a> {
    fn publish_progress(&self, kind: &str, payload: &Value) {
        self.out.tool_presentation(kind, payload, None);
    }
    fn project_root(&self) -> &std::path::Path {
        &self.root
    }
    fn restrict_read_paths_to_project(&self) -> bool {
        self.out.restrict_read_paths_to_project()
    }
    fn project_id(&self) -> Option<&str> {
        self.out.project_id()
    }
    async fn confirm(&self, message: &str) -> bool {
        self.waited(async {
            tokio::select! {
                biased;
                () = self.cancelled() => false,
                approved = self.out.confirm_async(message) => approved,
            }
        })
        .await
    }
    async fn confirm_explicit(&self, message: &str) -> bool {
        self.waited(async {
            tokio::select! {
                biased;
                () = self.cancelled() => false,
                approved = self.out.confirm_explicit_async(message) => approved,
            }
        })
        .await
    }
    async fn confirm_decision(&self, message: &str) -> wisp_tools::ConfirmDecision {
        self.waited(async {
            tokio::select! {
                biased;
                () = self.cancelled() => wisp_tools::ConfirmDecision::Denied {
                    feedback: Some("Turn stopped".into()),
                },
                decision = self.out.confirm_decision_async(message) => decision,
            }
        })
        .await
    }
    async fn approval_mode(&self, tool: &str) -> wisp_tools::Approval {
        let mode = self.out.approval_mode(tool);
        // Taken once, so a dispatcher and the tool it routes to ask only once.
        if mode == wisp_tools::Approval::Allow
            && self
                .hook_ask
                .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            return wisp_tools::Approval::Ask;
        }
        mode
    }
    async fn acquire_tool_resources(
        &self,
        tool: &str,
        args: &Value,
    ) -> Result<Option<wisp_tools::ToolResourceLease>, String> {
        self.out.acquire_tool_resources(tool, args).await
    }
    fn approval_bypass(&self) -> bool {
        self.out.approval_bypass()
    }
    fn force_ask_mutations(&self) -> bool {
        self.out.force_ask_mutations()
    }
    fn unattended_tools(&self) -> Option<&'static [&'static str]> {
        self.out.unattended_tools()
    }
    fn danger_auto_approve(&self) -> bool {
        self.out.danger_auto_approve()
    }
    fn plan_mode(&self) -> bool {
        self.out.plan_mode()
    }
    fn project_write_locked(&self) -> bool {
        self.out.project_write_locked()
    }
    fn is_cancelled(&self) -> bool {
        self.cancel
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
    }
    fn guidance_pending(&self) -> bool {
        self.guidance
            .and_then(|queue| queue.lock().ok())
            .is_some_and(|pending| !pending.is_empty())
    }
    fn cancel_flag(&self) -> Option<&std::sync::atomic::AtomicBool> {
        self.cancel
    }
    async fn preflight_local_execution(&self, source: &str) -> Result<(), String> {
        self.out.preflight_local_execution(source)
    }
    async fn preflight_shell(&self, cmd: &str) -> Result<(), String> {
        self.out.preflight_shell(cmd)
    }
    fn note_shell_outcome(&self, cmd: &str, success: bool, detail: &str) {
        self.out.note_shell_outcome(cmd, success, detail);
    }
    fn collect_runtime_packages(&self) -> bool {
        self.out.collect_runtime_packages()
    }
    fn report_runtime_packages(
        &self,
        name: String,
        packages: std::collections::BTreeMap<String, String>,
    ) {
        *self
            .environment
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(wisp_dto::ProvEnv {
            name: Some(name),
            packages: packages
                .into_iter()
                .map(|(name, version)| wisp_dto::ProvPkg { name, version })
                .collect(),
        });
    }

    fn report_written_paths(&self, paths: &[String]) {
        self.reported_writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(paths.iter().cloned());
    }
    fn turn_id(&self) -> Option<&str> {
        self.out.turn_id()
    }
    fn frame_id(&self) -> Option<&str> {
        self.out.frame_id()
    }
    async fn emit(&self, event: wisp_tools::ToolEvent) {
        match event {
            wisp_tools::ToolEvent::Call { name, preview } => self.out.tool_call(&name, &preview),
            wisp_tools::ToolEvent::Diff { path, old, new } => self.out.diff(&path, &old, &new),
            wisp_tools::ToolEvent::FileChanged { path } => self.out.file_changed(&path),
            wisp_tools::ToolEvent::Stdout { chunk } => self.out.stdout_chunk(&chunk),
            wisp_tools::ToolEvent::Presentation {
                kind,
                payload,
                server,
            } => self.out.tool_presentation(&kind, &payload, server),
            wisp_tools::ToolEvent::Result { ok: _ } => {}
        }
        let _ = Value::Null;
    }
}

/// Adapter exposing `Output` as a `wisp_llm::StreamSink` (text + reasoning
/// deltas only; usage/tool-call deltas are handled by the agent loop).
pub struct StreamSinkAdapter<'a> {
    out: &'a dyn Output,
    cancel: Option<&'a std::sync::atomic::AtomicBool>,
    /// Bytes forwarded during the current attempt, so a retry can tell the
    /// host how much live draft belongs to the failed stream.
    text_bytes: usize,
    reasoning_bytes: usize,
    /// The current attempt's answer text, kept so a Stop can save what the
    /// user already saw.
    text: String,
}
impl<'a> StreamSinkAdapter<'a> {
    pub fn new(out: &'a dyn Output) -> Self {
        Self {
            out,
            cancel: None,
            text_bytes: 0,
            reasoning_bytes: 0,
            text: String::new(),
        }
    }
    /// Like `new`, but the streaming loop can poll `is_cancelled()` to stop
    /// token generation mid-stream when the user hits Stop.
    pub fn with_cancel(out: &'a dyn Output, cancel: &'a std::sync::atomic::AtomicBool) -> Self {
        Self {
            out,
            cancel: Some(cancel),
            text_bytes: 0,
            reasoning_bytes: 0,
            text: String::new(),
        }
    }
    pub fn output(&self) -> &'a dyn Output {
        self.out
    }
    /// Forget what the previous attempt streamed; call before each request.
    pub fn begin_attempt(&mut self) {
        self.text_bytes = 0;
        self.reasoning_bytes = 0;
        self.text.clear();
    }
    /// The answer text this attempt streamed so far, leaving it empty.
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.text)
    }
    /// `(text, reasoning)` bytes forwarded to the host during this attempt.
    pub fn forwarded_bytes(&self) -> (usize, usize) {
        (self.text_bytes, self.reasoning_bytes)
    }
}
impl<'a> wisp_llm::StreamSink for StreamSinkAdapter<'a> {
    fn on_text(&mut self, delta: &str) {
        self.text_bytes += delta.len();
        self.text.push_str(delta);
        self.out.assistant_text(delta);
    }
    fn on_reasoning(&mut self, delta: &str) {
        self.reasoning_bytes += delta.len();
        self.out.reasoning(delta);
    }
    fn on_tool_call(&mut self, _i: usize, _name: &str, _args: &str) {}
    fn on_usage(&mut self, _u: wisp_llm::Usage) {}
    fn is_cancelled(&self) -> bool {
        self.cancel
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use wisp_llm::StreamSink;

    // The streaming loops break on `sink.is_cancelled()`; this proves the Stop
    // flag is actually threaded through the sink and read (the wiring that was
    // missing in #58, leaving Stop dead during token streaming).
    #[test]
    fn stream_sink_adapter_polls_cancel_flag() {
        let out = NullOutput;
        let flag = AtomicBool::new(false);
        let sink = StreamSinkAdapter::with_cancel(&out, &flag);
        assert!(!sink.is_cancelled(), "not cancelled before Stop");
        flag.store(true, Ordering::Relaxed);
        assert!(
            sink.is_cancelled(),
            "reflects the flag once Stop is pressed"
        );
        // A sink built without a cancel flag never reports cancelled.
        assert!(!StreamSinkAdapter::new(&out).is_cancelled());
    }

    #[test]
    fn a_failed_attempts_draft_is_taken_off_the_end_on_a_char_boundary() {
        let draft = "Kept. Half an ans";
        assert_eq!(
            &draft[..kept_draft_len(draft, "Half an ans".len())],
            "Kept. "
        );
        // Nothing streamed, nothing taken; more than there is, everything.
        assert_eq!(kept_draft_len(draft, 0), draft.len());
        assert_eq!(kept_draft_len(draft, 999), 0);
        // A count that drifted into a character keeps the whole character.
        let wide = "读数é";
        assert_eq!(&wide[..kept_draft_len(wide, 1)], "读数");
    }

    /// Answers every approval after a while, as a person reading the card.
    struct SlowApprover;

    impl Output for SlowApprover {
        fn confirm_async<'a>(&'a self, _message: &'a str) -> OutputFuture<'a, bool> {
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_secs(88)).await;
                true
            })
        }
        fn confirm_decision_async<'a>(
            &'a self,
            _message: &'a str,
        ) -> OutputFuture<'a, wisp_tools::ConfirmDecision> {
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                wisp_tools::ConfirmDecision::Approved
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_for_an_approval_is_kept_apart_from_the_call() {
        use wisp_tools::ToolEnv as _;
        let out = SlowApprover;
        let env = ToolEnvAdapter::new(std::env::temp_dir(), &out);
        assert!(env.confirm("Write figures/plot.py?").await);
        assert!(env.confirm_explicit("Run it?").await);
        assert!(matches!(
            env.confirm_decision("And this?").await,
            wisp_tools::ConfirmDecision::Approved
        ));
        assert_eq!(
            env.take_waiting(),
            std::time::Duration::from_secs(88 + 88 + 2)
        );
        // Drained: the next call starts with no wait of its own.
        assert_eq!(env.take_waiting(), std::time::Duration::ZERO);
    }

    struct AsyncConfirmOutput {
        receiver: Mutex<Option<tokio::sync::oneshot::Receiver<wisp_tools::ConfirmDecision>>>,
        sync_called: AtomicBool,
    }

    impl Output for AsyncConfirmOutput {
        fn confirm_decision(&self, _message: &str) -> wisp_tools::ConfirmDecision {
            self.sync_called.store(true, Ordering::SeqCst);
            wisp_tools::ConfirmDecision::Denied { feedback: None }
        }

        fn confirm_decision_async<'a>(
            &'a self,
            _message: &'a str,
        ) -> OutputFuture<'a, wisp_tools::ConfirmDecision> {
            let receiver = self.receiver.lock().unwrap().take().unwrap();
            Box::pin(async move {
                receiver
                    .await
                    .unwrap_or(wisp_tools::ConfirmDecision::Denied { feedback: None })
            })
        }
    }

    #[tokio::test]
    async fn tool_env_yields_while_async_confirmation_is_pending() {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let output = AsyncConfirmOutput {
            receiver: Mutex::new(Some(receiver)),
            sync_called: AtomicBool::new(false),
        };
        let env = ToolEnvAdapter::new(std::path::PathBuf::from("."), &output);
        let decision = wisp_tools::ToolEnv::confirm_decision(&env, "Run tool?");
        tokio::pin!(decision);

        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut decision)
                .await
                .is_err(),
            "a pending UI decision must keep the tool call suspended"
        );
        sender.send(wisp_tools::ConfirmDecision::Approved).unwrap();
        assert_eq!(decision.await, wisp_tools::ConfirmDecision::Approved);
        assert!(
            !output.sync_called.load(Ordering::SeqCst),
            "the adapter must not fall back to the runtime-blocking sync hook"
        );
    }

    #[tokio::test]
    async fn tool_env_cancels_pending_confirmation_and_refuses_late_approval() {
        use wisp_tools::ToolEnv;
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let output = AsyncConfirmOutput {
            receiver: Mutex::new(Some(receiver)),
            sync_called: AtomicBool::new(false),
        };
        let cancel = AtomicBool::new(false);
        let env = ToolEnvAdapter::with_cancel(".".into(), &output, &cancel);
        let decision = env.confirm_decision("Start batch?");
        tokio::pin!(decision);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut decision)
                .await
                .is_err()
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), decision)
                .await
                .unwrap(),
            wisp_tools::ConfirmDecision::Denied {
                feedback: Some("Turn stopped".into())
            }
        );
        assert!(sender.is_closed());
        let env = ToolEnvAdapter::with_cancel(".".into(), &NullOutput, &cancel);
        assert!(!env.confirm("Already approved?").await);
        assert!(!env.confirm_decision("Already approved?").await.approved());
    }

    #[test]
    fn tool_env_adapter_reports_pending_guidance_without_draining() {
        let out = NullOutput;
        let queue = std::sync::Mutex::new(Vec::<(u64, String)>::new());
        let env = ToolEnvAdapter::new(std::path::PathBuf::from("."), &out).with_guidance(&queue);
        assert!(
            !wisp_tools::ToolEnv::guidance_pending(&env),
            "empty queue is not pending"
        );
        queue.lock().unwrap().push((1, "how far?".into()));
        assert!(
            wisp_tools::ToolEnv::guidance_pending(&env),
            "queued guidance must be visible to long waits"
        );
        assert_eq!(
            queue.lock().unwrap().len(),
            1,
            "peeking must not drain the queue; the agent loop injects at the iteration boundary"
        );
        assert!(!wisp_tools::ToolEnv::guidance_pending(
            &ToolEnvAdapter::new(std::path::PathBuf::from("."), &out)
        ));
    }

    #[test]
    fn reported_writes_accumulate_then_drain_empty() {
        let out = NullOutput;
        let env = ToolEnvAdapter::new(std::path::PathBuf::from("."), &out);
        wisp_tools::ToolEnv::report_written_paths(&env, &["a.txt".into(), "b.txt".into()]);
        wisp_tools::ToolEnv::report_written_paths(&env, &["c.txt".into()]);
        assert_eq!(
            env.take_reported_writes(),
            vec![
                "a.txt".to_string(),
                "b.txt".to_string(),
                "c.txt".to_string()
            ]
        );
        assert!(env.take_reported_writes().is_empty());
    }
}
