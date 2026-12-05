use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::{mpsc, oneshot};
use wisp_core::{Output, OutputFuture};
use wisp_dto::PendingToolApproval;
use wisp_llm::Message;
use wisp_tools::{Approval, ConfirmDecision};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolOutcome {
    pub call_id: String,
    pub ok: bool,
    pub duration_ms: u64,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct OutcomeEvent {
    pub kind: String,
    pub outcome: ToolOutcome,
}

/// The `kind` of the event that says which artifact versions a turn
/// recorded.
pub const ARTIFACTS_EVENT: &str = "ServerArtifacts";

/// Kept beside a conversation's messages when a turn ends having recorded
/// artifacts: the versions it recorded, and the last tool call of the turn,
/// so a client can show the files under the answer that closes that call's
/// turn. A client finds the call among its rows by id, whatever page of the
/// transcript it has loaded.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactsEvent {
    pub kind: String,
    pub call_id: String,
    pub versions: Vec<String>,
}

/// The id of the last tool call among `messages`: the latest tool result's
/// call, or the last call the model asked for when its result never came.
pub(crate) fn last_call(messages: &[Message]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find_map(|message| match message.role {
            wisp_llm::Role::Tool => message.tool_call_id.clone(),
            wisp_llm::Role::Assistant => message.tool_calls.last().map(|call| call.id.clone()),
            _ => None,
        })
}

pub struct PersistedMessage {
    pub message: Message,
    pub outcome: Option<ToolOutcome>,
}

/// Tokens the running or latest turn has used, summed over its model calls,
/// and how full the context was after the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cached: u64,
    pub context_tokens: usize,
    pub max_context: usize,
}

/// What one model call used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageCall {
    /// Unix seconds.
    pub created_at: i64,
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cached: u64,
    pub ctx_tokens: usize,
    pub max_context: usize,
}

/// A model call's usage as it is saved with the conversation: the event
/// the WebView desktop writes, so both count from the same rows. `kind`
/// leads, which is what the usage queries look for.
#[derive(serde::Serialize)]
pub struct UsageEvent<'a> {
    pub kind: &'static str,
    pub frame_id: &'a str,
    pub round: u64,
    pub model: &'a str,
    pub created_at: i64,
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cached: u64,
    pub ctx_tokens: usize,
    pub max_context: usize,
}

/// The question the registry asks before a tool that needs approval runs.
/// Anything else (a dangerous shell command, for one) is a different question
/// and is never answered by a remembered "allow this tool".
pub fn tool_question(tool: &str) -> String {
    format!("Run tool '{tool}'?")
}

#[derive(Default)]
pub struct Live {
    pub running: bool,
    pub session_permission: wisp_dto::native_conversations::SessionPermission,
    /// Only this eligible turn may use the grant; explicit review and batch
    /// tasks never set it. The grant itself survives between turns.
    pub session_permission_turn: Option<String>,
    pub review_required_turn: Option<String>,
    /// Identifies the exact running turn for external progress/stop clients.
    pub turn_id: String,
    /// The conversation timer's turn is open: it runs, or it ended and a
    /// correction or Stop-hook continuation is to go on with it. No timer
    /// fires and no guidance is taken meanwhile.
    pub timer_open: bool,
    /// The latest work over many items (`map_items`) the conversation ran,
    /// as it went; kept after its turn until another one starts.
    pub swarm: Option<wisp_dto::SwarmProgress>,
    /// Whether the running turn still reads guidance. It stops once the turn
    /// has looked for the last time, so nothing is put in after that.
    pub guidable: bool,
    /// Changes when a turn starts or finishes, invalidating in-flight store reads.
    pub generation: u64,
    pub messages: Vec<Message>,
    /// The seqs of the saved messages `messages` starts with, as the turn
    /// found them, so rows that go after a saved message can be placed
    /// while it runs.
    pub message_seqs: Vec<i64>,
    pub resources: Vec<wisp_store::MessageResourceLink>,
    /// The highest message seq when the turn started; what is recorded
    /// after it belongs to the running turn.
    pub saved_through: i64,
    pub next_before_seq: Option<i64>,
    /// How many of the user's messages come before the page the running
    /// turn started from.
    pub user_offset: usize,
    pub draft: String,
    pub error: Option<String>,
    pub tool: String,
    pub preview: String,
    pub last_result: Option<(bool, u64)>,
    pub outcomes: HashMap<String, ToolOutcome>,
    pub approvals: HashMap<String, (PendingToolApproval, oneshot::Sender<ConfirmDecision>)>,
    /// Choices that must receive their own explicit answer.
    pub explicit_approvals: HashSet<String>,
    pub questions: HashMap<String, crate::acp_questions::PendingQuestion>,
    pub usage: Option<TokenUsage>,
    /// What each model call of the running turn used, in order, to be saved
    /// when the turn ends.
    pub calls: Vec<UsageCall>,
    /// What the model is thinking in the request that is in flight.
    pub reasoning: String,
    /// Files the running turn's tools wrote, to be recorded as artifacts
    /// when it ends.
    pub written: Vec<String>,
    /// Tools the user allowed for the rest of this conversation. Kept in
    /// memory only: a restart asks again.
    pub allowed_tools: HashSet<String>,
    /// Questions suggested after the latest answer, until the next turn.
    pub follow_ups: Vec<String>,
    /// The model is being asked for them right now.
    pub suggesting: bool,
    /// The review that followed the latest turn, until the next turn.
    pub review: Option<Result<crate::review::Review, String>>,
    /// Your command hooks that failed in the latest turn, or a project's
    /// hooks file that was not run, until the next turn.
    pub hook_failures: Vec<String>,
    /// The reviewer is reading the latest turn right now.
    pub reviewing: bool,
    /// A memory the model drafted after the latest turn, for the
    /// researcher to confirm, until the next turn.
    pub memory_proposal: Option<crate::turn_memory::MemoryProposal>,
    /// The model is drafting it right now.
    pub proposing: bool,
    /// Why the latest turn's loop stopped short (`max_iterations`), if it
    /// did.
    pub stop_reason: Option<String>,
    /// What the running turn's tool calls reported doing, to be kept in
    /// the execution log when it ends.
    pub provenance: Vec<wisp_core::provenance::ProvenanceRecord>,
    /// A model request of the running turn that failed and is being sent
    /// again, until the model says or does something or the turn ends.
    pub recovery: Option<wisp_dto::native_conversations::StreamRecoveryState>,
    pub recovered_after: Option<u64>,
    pub review_transitions: crate::review::Transitions,
    /// What the latest Wisp turn sent the model, kind by kind with tool
    /// definitions, as the core counted it. Kept in memory only, as the
    /// WebView keeps its agent: gone with a restart, a new turn's start, a
    /// compaction or its undo, and an undone turn.
    pub context: Option<crate::model_view::SentContext>,
}

pub struct Session {
    pub live: Mutex<Live>,
    pub(crate) turn_observers: Mutex<HashMap<String, mpsc::UnboundedSender<TurnEvent>>>,
    pub cancel: Arc<AtomicBool>,
    /// Serializes acceptance, including the durable request-id check.
    pub accept: tokio::sync::Mutex<()>,
    /// Woken whenever `suggesting` or `reviewing` is cleared.
    pub suggested: tokio::sync::Notify,
    pub runtime: Mutex<Option<wisp_runtime::RuntimeManager>>,
    /// The ACP agent this conversation talks to, kept between its turns.
    pub acp: tokio::sync::Mutex<Option<crate::acp_turn::AcpLive>>,
    /// What the user said while a turn ran, for the turn to read at its
    /// next step instead of after it ends.
    pub guidance: wisp_core::GuidanceQueue,
    /// Numbers each piece of guidance.
    pub guided: std::sync::atomic::AtomicU64,
    /// Messages written while a turn ran, to go as turns end.
    pub(crate) queue: Mutex<crate::queue::Waiting>,
    #[cfg(test)]
    pub snapshot_after_read: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            live: Mutex::new(Live::default()),
            turn_observers: Mutex::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            accept: Default::default(),
            suggested: Default::default(),
            runtime: Mutex::new(None),
            acp: Default::default(),
            guidance: Default::default(),
            guided: Default::default(),
            queue: Default::default(),
            #[cfg(test)]
            snapshot_after_read: Mutex::new(None),
        }
    }
}

/// Progress for clients of one explicitly registered turn. Arguments,
/// tool results and reasoning never cross this boundary.
pub(crate) enum TurnEvent {
    Text(String),
    Rewind(usize),
    ToolStarted(String),
    ToolFinished(String, bool),
    Approval(PendingToolApproval),
    Answer(String),
    Finished(Option<String>),
}

pub(crate) struct TurnObserver {
    session: Arc<Session>,
    turn: String,
}
impl Drop for TurnObserver {
    fn drop(&mut self) {
        self.session
            .turn_observers
            .lock()
            .unwrap()
            .remove(&self.turn);
    }
}

impl Session {
    pub(crate) fn set_session_permission(
        &self,
        enabled: bool,
    ) -> wisp_dto::native_conversations::SessionPermission {
        let mut live = self.live.lock().unwrap();
        live.session_permission.enabled = enabled;
        live.session_permission.revision = live.session_permission.revision.saturating_add(1);
        if enabled
            && live.running
            && !self.cancel.load(Ordering::Relaxed)
            && live.session_permission_turn.as_deref() == Some(live.turn_id.as_str())
            && live.review_required_turn.as_deref() != Some(live.turn_id.as_str())
        {
            let eligible: Vec<_> = live
                .approvals
                .keys()
                .filter(|id| !live.explicit_approvals.contains(*id))
                .cloned()
                .collect();
            for id in eligible {
                if let Some((_, sender)) = live.approvals.remove(&id) {
                    let _ = sender.send(ConfirmDecision::Approved);
                }
            }
        }
        live.session_permission
    }

    pub(crate) fn cancel_questions(&self, turn: &str) {
        self.live
            .lock()
            .unwrap()
            .questions
            .retain(|_, question| question.turn != turn);
    }

    pub(crate) fn observe_turn(
        self: &Arc<Self>,
        turn: &str,
    ) -> (TurnObserver, mpsc::UnboundedReceiver<TurnEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        self.turn_observers.lock().unwrap().insert(turn.into(), tx);
        (
            TurnObserver {
                session: self.clone(),
                turn: turn.into(),
            },
            rx,
        )
    }

    pub(crate) fn publish(&self, turn: &str, event: TurnEvent) {
        if let Some(tx) = self.turn_observers.lock().unwrap().get(turn) {
            let _ = tx.send(event);
        }
    }

    pub(crate) fn stop_turn(&self, turn: &str) -> bool {
        let mut live = self.live.lock().unwrap();
        if !live.running || live.turn_id != turn {
            return false;
        }
        self.cancel.store(true, Ordering::Relaxed);
        live.questions.clear();
        for (_, (_, sender)) in live.approvals.drain() {
            let _ = sender.send(ConfirmDecision::Denied {
                feedback: Some("Turn stopped".into()),
            });
        }
        true
    }
    pub(crate) fn update_swarm(&self, progress: wisp_dto::SwarmProgress) {
        let mut live = self.live.lock().unwrap();
        match &mut live.swarm {
            Some(current) => current.merge(progress),
            None => live.swarm = Some(progress),
        }
    }
    pub fn stop(&self) {
        let mut live = self.live.lock().unwrap();
        self.cancel.store(true, Ordering::Relaxed);
        live.questions.clear();
        for (_, (_, sender)) in live.approvals.drain() {
            let _ = sender.send(ConfirmDecision::Denied {
                feedback: Some("Turn stopped".into()),
            });
        }
    }
}

#[cfg(test)]
mod turn_observer_tests {
    use super::*;

    #[test]
    fn browser_panel_observer_hears_only_its_turn_and_unsubscribes_on_drop() {
        let session = Arc::new(Session::default());
        let (guard, mut events) = session.observe_turn("panel-turn");
        session.publish("desktop-turn", TurnEvent::Text("private".into()));
        assert!(events.try_recv().is_err());
        session.publish("panel-turn", TurnEvent::Text("answer".into()));
        assert!(matches!(events.try_recv().unwrap(), TurnEvent::Text(text) if text == "answer"));
        drop(guard);
        assert!(session.turn_observers.lock().unwrap().is_empty());
    }

    #[test]
    fn browser_panel_stop_cannot_cancel_a_replacement_turn() {
        let session = Session::default();
        {
            let mut live = session.live.lock().unwrap();
            live.running = true;
            live.turn_id = "new-turn".into();
        }
        assert!(!session.stop_turn("old-turn"));
        assert!(!session.cancel.load(Ordering::Relaxed));
        assert!(session.stop_turn("new-turn"));
        assert!(session.cancel.load(Ordering::Relaxed));
    }
}

#[derive(Clone)]
pub struct ServerOutput {
    pub session: Arc<Session>,
    pub frame: String,
    pub project: String,
    pub turn: String,
    /// A bridged call keeps its own approval identity even when the ACP
    /// program reports another tool's progress at the same time.
    pub tool_context: Option<(String, String)>,
    pub persist: mpsc::UnboundedSender<PersistedMessage>,
    /// The conversation runs tools that change things without asking.
    pub full_access: bool,
    /// The conversation plans: tools that change things refuse to run.
    pub plan_mode: bool,
    /// Tools the user allowed for good in this project, as of the turn's
    /// start. They answer the standard tool question only.
    pub always: HashSet<String>,
    /// Another lab member's mail started the turn: it asks before every
    /// tool outside a short list and reads only inside the project.
    pub lab_mail: bool,
    /// An exploration round froze the project: this conversation keeps to
    /// tools that change nothing.
    pub write_locked: bool,
    /// The turn runs in an exploration: local code may not name the
    /// mainline's folder.
    pub isolation: Option<wisp_runs::exploration_isolation::ExplorationIsolationBoundary>,
    /// The project's approval mode and rules for single tools, as of the
    /// turn's start.
    pub approvals: crate::approvals::ProjectApprovals,
    /// Your command hooks and a trusted project file's, as of the turn's
    /// start.
    pub hooks: Arc<crate::hooks::TurnHooks>,
}

impl ServerOutput {
    fn permission_decision<'a>(
        &'a self,
        message: &'a str,
        allow_grant: bool,
    ) -> OutputFuture<'a, ConfirmDecision> {
        Box::pin(async move {
            let id = uuid::Uuid::new_v4().to_string();
            let (sender, receiver) = oneshot::channel();
            {
                let mut live = self.session.live.lock().unwrap();
                if self.session.cancel.load(Ordering::Relaxed) {
                    return ConfirmDecision::Denied {
                        feedback: Some("Turn stopped".into()),
                    };
                }
                // Check under the same lock used to grant and release pending
                // approvals, so enabling cannot race a newly queued question.
                if allow_grant
                    && self.session_permission_applies(&live)
                    && live.session_permission.enabled
                {
                    return ConfirmDecision::Approved;
                }
                let (tool, preview) = self
                    .tool_context
                    .clone()
                    .unwrap_or_else(|| (live.tool.clone(), live.preview.clone()));
                let allowed = live.allowed_tools.contains(&tool) || self.always.contains(&tool);
                let explicit_review = self.lab_mail
                    || live.review_required_turn.as_deref() == Some(self.turn.as_str());
                if allow_grant && allowed && !explicit_review && message == tool_question(&tool) {
                    return ConfirmDecision::Approved;
                }
                // A delegated batch puts its own plan to the researcher when
                // any task can change something, so it is not asked about
                // twice. Another member's mail still asks first.
                if allow_grant
                    && !explicit_review
                    && matches!(
                        tool.as_str(),
                        crate::delegation::DELEGATE | crate::workflows::RUN_SELECTED
                    )
                    && message == tool_question(&tool)
                {
                    return ConfirmDecision::Approved;
                }
                if !allow_grant {
                    live.explicit_approvals.insert(id.clone());
                }
                live.approvals.insert(
                    id.clone(),
                    (
                        PendingToolApproval {
                            approval_id: id.clone(),
                            frame_id: self.frame.clone(),
                            message: message.into(),
                            tool,
                            preview,
                        },
                        sender,
                    ),
                );
                self.session.publish(
                    &self.turn,
                    TurnEvent::Approval(live.approvals[&id].0.clone()),
                );
            }
            let _waiting = ApprovalWait {
                session: self.session.clone(),
                id,
            };
            receiver.await.unwrap_or(ConfirmDecision::Denied {
                feedback: Some("Approval expired".into()),
            })
        })
    }

    pub(crate) fn full_session_permission(&self) -> bool {
        let live = self.session.live.lock().unwrap();
        self.session_permission_applies(&live) && live.session_permission.enabled
    }

    pub(crate) fn explicit_review_required(&self) -> bool {
        self.lab_mail
            || self
                .session
                .live
                .lock()
                .unwrap()
                .review_required_turn
                .as_deref()
                == Some(self.turn.as_str())
    }

    fn session_permission_applies(&self, live: &Live) -> bool {
        live.running
            && live.turn_id == self.turn
            && live.session_permission_turn.as_deref() == Some(self.turn.as_str())
            && live.review_required_turn.as_deref() != Some(self.turn.as_str())
            && !self.lab_mail
            && !self.plan_mode
            && !self.write_locked
            && !self.session.cancel.load(Ordering::Relaxed)
    }

    fn hooks_failed(&self, outcome: &crate::hooks::HookOutcome) {
        if !outcome.errors.is_empty() {
            self.session
                .live
                .lock()
                .unwrap()
                .hook_failures
                .extend(outcome.errors.iter().cloned());
        }
    }
}

struct ApprovalWait {
    session: Arc<Session>,
    id: String,
}
impl Drop for ApprovalWait {
    fn drop(&mut self) {
        let mut live = self.session.live.lock().unwrap();
        live.approvals.remove(&self.id);
        live.explicit_approvals.remove(&self.id);
    }
}

impl Output for ServerOutput {
    fn tool_presentation(
        &self,
        kind: &str,
        payload: &serde_json::Value,
        _server: Option<std::sync::Arc<dyn wisp_tools::McpAppServer>>,
    ) {
        if kind != wisp_dto::SWARM_PRESENTATION {
            return;
        }
        let Ok(progress) = serde_json::from_value::<wisp_dto::SwarmProgress>(payload.clone())
        else {
            return;
        };
        self.session.update_swarm(progress);
    }
    fn assistant_text(&self, delta: &str) {
        let mut live = self.session.live.lock().unwrap();
        // The model answers again: the request it was retrying went through.
        live.recovery = None;
        live.draft.push_str(delta);
        self.session
            .publish(&self.turn, TurnEvent::Text(delta.into()));
    }
    fn reasoning(&self, delta: &str) {
        let mut live = self.session.live.lock().unwrap();
        live.recovery = None;
        live.reasoning.push_str(delta);
    }
    fn tool_call(&self, name: &str, _: &str) {
        self.session.live.lock().unwrap().recovery = None;
        self.session
            .publish(&self.turn, TurnEvent::ToolStarted(name.into()));
    }
    fn compaction_started(&self, _: &str) {
        self.session.live.lock().unwrap().recovery = None;
    }
    fn stream_recovery(&self, recovery: &wisp_core::StreamRecovery) {
        use wisp_dto::native_conversations::{StreamRecoveryCause, StreamRecoveryPhase};
        let mut live = self.session.live.lock().unwrap();
        let phase = match recovery.phase {
            wisp_core::StreamRecoveryPhase::Recovered => {
                live.recovery = None;
                live.recovered_after = Some(recovery.attempt as u64);
                return;
            }
            wisp_core::StreamRecoveryPhase::Waiting => {
                // What the failed attempt streamed was never an answer and
                // never enters the context: the retry must not be spliced
                // onto it.
                let keep = wisp_core::kept_draft_len(&live.draft, recovery.discarded_text_bytes);
                live.draft.truncate(keep);
                let keep =
                    wisp_core::kept_draft_len(&live.reasoning, recovery.discarded_reasoning_bytes);
                live.reasoning.truncate(keep);
                self.session
                    .publish(&self.turn, TurnEvent::Rewind(recovery.discarded_text_bytes));
                StreamRecoveryPhase::Waiting
            }
            wisp_core::StreamRecoveryPhase::Reconnecting => StreamRecoveryPhase::Reconnecting,
        };
        live.recovered_after = None;
        live.recovery = Some(wisp_dto::native_conversations::StreamRecoveryState {
            phase,
            cause: match recovery.kind {
                wisp_core::StreamRecoveryKind::Request => StreamRecoveryCause::Request,
                wisp_core::StreamRecoveryKind::Stream => StreamRecoveryCause::Stream,
            },
            attempt: recovery.attempt as u64,
            max_attempts: recovery.max_attempts as u64,
            retry_in_ms: u64::try_from(recovery.retry_in.as_millis()).unwrap_or(u64::MAX),
            error: recovery.error.clone(),
        });
    }
    fn plan_mode(&self) -> bool {
        self.plan_mode
    }
    fn file_changed(&self, path: &str) {
        self.session.live.lock().unwrap().written.push(path.into());
    }
    fn collect_runtime_packages(&self) -> bool {
        true
    }
    fn provenance(&self, record: &wisp_core::provenance::ProvenanceRecord) {
        let mut live = self.session.live.lock().unwrap();
        if record.success {
            live.written.extend(record.files_written.iter().cloned());
        }
        live.provenance.push(record.clone());
    }
    fn tool_result(&self, name: &str, ok: bool, _: &str, duration_ms: u64) {
        self.session.live.lock().unwrap().last_result = Some((ok, duration_ms));
        self.session
            .publish(&self.turn, TurnEvent::ToolFinished(name.into(), ok));
    }
    fn usage(
        &self,
        _round: usize,
        input: u64,
        output: u64,
        reasoning: u64,
        cached: u64,
        ctx_tokens: usize,
        max_context: usize,
        context_usage: wisp_core::ContextUsage,
    ) {
        let mut live = self.session.live.lock().unwrap();
        // What this request was made of; what each kind holds is read
        // from the agent when the turn ends.
        let sent = live.context.get_or_insert_with(Default::default);
        sent.usage = context_usage;
        sent.max_context = max_context;
        live.calls.push(UsageCall {
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs() as i64)
                .unwrap_or_default(),
            input,
            output,
            reasoning,
            cached,
            ctx_tokens,
            max_context,
        });
        let usage = live.usage.get_or_insert_with(TokenUsage::default);
        usage.input += input;
        usage.output += output;
        usage.reasoning += reasoning;
        usage.cached += cached;
        usage.context_tokens = ctx_tokens;
        usage.max_context = max_context;
    }
    fn on_message(&self, msg: &Message) {
        let mut live = self.session.live.lock().unwrap();
        live.recovery = None;
        if msg.role == wisp_llm::Role::Assistant {
            live.draft.clear();
            // The thought belonged to the request this message answers.
            live.reasoning.clear();
            if msg.tool_calls.is_empty() {
                self.session
                    .publish(&self.turn, TurnEvent::Answer(msg.content.as_text()));
            }
        }
        live.messages.push(msg.clone());
        let outcome = if msg.role == wisp_llm::Role::Tool {
            live.last_result.take().and_then(|(ok, duration_ms)| {
                msg.tool_call_id.as_ref().map(|id| ToolOutcome {
                    call_id: id.clone(),
                    ok,
                    duration_ms,
                })
            })
        } else {
            None
        };
        if let Some(outcome) = &outcome {
            live.outcomes
                .insert(outcome.call_id.clone(), outcome.clone());
        }
        if self
            .persist
            .send(PersistedMessage {
                message: msg.clone(),
                outcome,
            })
            .is_err()
        {
            self.session.cancel.store(true, Ordering::Relaxed);
            live.error = Some("Conversation could not be saved; stopping the turn".into());
        }
    }
    fn approval_mode(&self, tool: &str) -> Approval {
        self.approvals.mode(tool)
    }
    fn pre_tool_use<'a>(
        &'a self,
        tool: &'a str,
        args: &'a serde_json::Value,
    ) -> wisp_core::OutputFuture<'a, wisp_core::PreToolDecision> {
        Box::pin(async move {
            {
                let mut live = self.session.live.lock().unwrap();
                live.tool = tool.into();
                live.preview = serde_json::to_string_pretty(args).unwrap_or_default();
            }
            let outcome = self
                .hooks
                .fire(
                    wisp_dto::HookEvent::PreToolUse,
                    Some(tool),
                    serde_json::json!({ "tool_name": tool, "tool_input": args }),
                )
                .await;
            self.hooks_failed(&outcome);
            match outcome.block {
                Some(reason) => wisp_core::PreToolDecision::Block(reason),
                None if outcome.ask => wisp_core::PreToolDecision::Ask,
                None => wisp_core::PreToolDecision::Continue,
            }
        })
    }
    fn post_tool_use<'a>(
        &'a self,
        tool: &'a str,
        args: &'a serde_json::Value,
        result: &'a wisp_tools::ToolResult,
    ) -> wisp_core::OutputFuture<'a, Option<String>> {
        Box::pin(async move {
            let event = match result.success {
                true => wisp_dto::HookEvent::PostToolUse,
                false => wisp_dto::HookEvent::PostToolUseFailure,
            };
            let outcome = self
                .hooks
                .fire(
                    event,
                    Some(tool),
                    serde_json::json!({
                        "tool_name": tool,
                        "tool_input": args,
                        "tool_response": { "success": result.success, "content": result.content },
                    }),
                )
                .await;
            self.hooks_failed(&outcome);
            outcome.feedback()
        })
    }
    fn force_ask_mutations(&self) -> bool {
        // The project's mode can skip the question before changes; another
        // member's mail always asks.
        (!self.full_access
            && !self.full_session_permission()
            && self.approvals.asks_before_changes())
            || self.explicit_review_required()
    }
    fn unattended_tools(&self) -> Option<&'static [&'static str]> {
        self.lab_mail
            .then_some(crate::channels::lab_mail::UNATTENDED_TOOLS)
    }
    fn restrict_read_paths_to_project(&self) -> bool {
        self.lab_mail || self.isolation.is_some()
    }
    fn project_write_locked(&self) -> bool {
        self.write_locked
    }
    fn preflight_local_execution(&self, source: &str) -> Result<(), String> {
        match &self.isolation {
            Some(boundary) => boundary.check_local_source(source),
            None => Ok(()),
        }
    }
    fn approval_bypass(&self) -> bool {
        !self.explicit_review_required()
            && (self.full_access || self.full_session_permission() || self.approvals.bypasses_all())
    }
    fn danger_auto_approve(&self) -> bool {
        (self.full_session_permission() || self.approvals.bypasses_all())
            && !self.explicit_review_required()
    }
    fn confirm(&self, _: &str) -> bool {
        false
    }
    fn confirm_async<'a>(&'a self, message: &'a str) -> OutputFuture<'a, bool> {
        Box::pin(async move { self.confirm_decision_async(message).await.approved() })
    }
    fn confirm_decision_async<'a>(&'a self, message: &'a str) -> OutputFuture<'a, ConfirmDecision> {
        self.permission_decision(
            message,
            !message.starts_with(wisp_tools::image::RESIZE_CONFIRM_PREFIX),
        )
    }
    fn confirm_explicit_async<'a>(&'a self, message: &'a str) -> OutputFuture<'a, bool> {
        Box::pin(async move { self.permission_decision(message, false).await.approved() })
    }
    fn frame_id(&self) -> Option<&str> {
        Some(&self.frame)
    }
    fn project_id(&self) -> Option<&str> {
        Some(&self.project)
    }
    fn turn_id(&self) -> Option<&str> {
        Some(&self.turn)
    }
    fn provenance_scope(&self) -> Option<String> {
        Some(self.frame.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn stop_releases_approval_waiters_and_prevents_new_approvals() {
        let session = Arc::new(Session::default());
        let (tx, _rx) = mpsc::unbounded_channel();
        let out = ServerOutput {
            session: session.clone(),
            frame: "s".into(),
            project: "p".into(),
            turn: "t".into(),
            tool_context: None,
            persist: tx,
            full_access: false,
            plan_mode: false,
            always: Default::default(),
            lab_mail: false,
            write_locked: false,
            isolation: None,
            approvals: Default::default(),
            hooks: Default::default(),
        };
        assert!(out.force_ask_mutations());
        assert!(!out.approval_bypass());
        let approval = out.confirm_decision_async("write file");
        tokio::pin!(approval);
        tokio::select! { _ = &mut approval => panic!("must wait"), _ = tokio::task::yield_now() => {} }
        assert_eq!(session.live.lock().unwrap().approvals.len(), 1);
        session.stop();
        assert!(matches!(approval.await, ConfirmDecision::Denied { .. }));
        assert!(matches!(
            out.confirm_decision_async("later").await,
            ConfirmDecision::Denied { .. }
        ));
    }

    fn output(session: &Arc<Session>, full_access: bool) -> ServerOutput {
        ServerOutput {
            session: session.clone(),
            frame: "s".into(),
            project: "p".into(),
            turn: "t".into(),
            tool_context: None,
            persist: mpsc::unbounded_channel().0,
            full_access,
            plan_mode: false,
            always: Default::default(),
            lab_mail: false,
            write_locked: false,
            isolation: None,
            approvals: Default::default(),
            hooks: Default::default(),
        }
    }

    fn watched_output(session: &Arc<Session>) -> ServerOutput {
        let mut live = session.live.lock().unwrap();
        live.running = true;
        live.turn_id = "t".into();
        live.session_permission_turn = Some("t".into());
        drop(live);
        output(session, false)
    }

    #[tokio::test]
    async fn session_permission_releases_only_its_wait_and_is_live_revocable() {
        let child = Arc::new(Session::default());
        let sibling = Arc::new(Session::default());
        let out = watched_output(&child);
        let other = watched_output(&sibling);
        let waiting = out.confirm_decision_async("A dangerous command. Run it?");
        let other_waiting = other.confirm_decision_async("Run tool 'write'?");
        tokio::pin!(waiting, other_waiting);
        tokio::select! { _ = &mut waiting => panic!("must wait"), _ = tokio::task::yield_now() => {} }
        tokio::select! { _ = &mut other_waiting => panic!("must wait"), _ = tokio::task::yield_now() => {} }
        assert_eq!(child.live.lock().unwrap().approvals.len(), 1);
        assert_eq!(sibling.live.lock().unwrap().approvals.len(), 1);
        assert!(child.set_session_permission(true).enabled);
        assert!(waiting.await.approved());
        assert!(child.live.lock().unwrap().approvals.is_empty());
        assert_eq!(sibling.live.lock().unwrap().approvals.len(), 1);
        assert!(out.approval_bypass() && out.danger_auto_approve());
        assert!(!out.force_ask_mutations());
        assert!(out
            .confirm_decision_async("The next custom question")
            .await
            .approved());
        assert!(!child.set_session_permission(false).enabled);
        assert!(!out.approval_bypass() && !out.danger_auto_approve());
        assert!(out.force_ask_mutations());
        let later = out.confirm_decision_async("Run tool 'write'?");
        tokio::pin!(later);
        tokio::select! { _ = &mut later => panic!("revoked grant must ask"), _ = tokio::task::yield_now() => {} }
        assert_eq!(child.live.lock().unwrap().approvals.len(), 1);
        child.stop();
        assert!(!later.await.approved());
        sibling.stop();
        assert!(!other_waiting.await.approved());
    }

    #[tokio::test]
    async fn session_permission_keeps_explicit_choices_pending_even_when_toggled() {
        let session = Arc::new(Session::default());
        let out = watched_output(&session);
        session.set_session_permission(true);
        let explicit = out.confirm_explicit_async("Share this personal tab?");
        let resize = out.confirm_decision_async("IMAGE_RESIZE_CONFIRM:large image");
        tokio::pin!(explicit, resize);
        tokio::select! { _ = &mut explicit => panic!("explicit choice must wait"), _ = tokio::task::yield_now() => {} }
        tokio::select! { _ = &mut resize => panic!("resize must wait"), _ = tokio::task::yield_now() => {} }
        session.set_session_permission(false);
        session.set_session_permission(true);
        assert_eq!(session.live.lock().unwrap().approvals.len(), 2);
        assert_eq!(session.live.lock().unwrap().explicit_approvals.len(), 2);
        session.stop();
        assert!(!explicit.await);
        assert!(!resize.await.approved());
        assert!(session.live.lock().unwrap().explicit_approvals.is_empty());
    }

    #[tokio::test]
    async fn session_permission_cannot_release_a_restricted_turn_or_revive_a_stopped_one() {
        let child = Arc::new(Session::default());
        let out = watched_output(&child);
        // Explicit review turns (mandate/lab), plan/freeze turns and delegated
        // batches never receive this turn marker.
        child.live.lock().unwrap().session_permission_turn = None;
        let waiting = out.confirm_decision_async("Explicit review");
        tokio::pin!(waiting);
        tokio::select! { _ = &mut waiting => panic!("must wait"), _ = tokio::task::yield_now() => {} }
        child.set_session_permission(true);
        assert!(!out.full_session_permission());
        assert_eq!(child.live.lock().unwrap().approvals.len(), 1);
        child.stop();
        assert!(!waiting.await.approved());
        child.live.lock().unwrap().session_permission_turn = Some("t".into());
        child.set_session_permission(true);
        assert!(!out.full_session_permission());
        assert!(!out.confirm_decision_async("after stop").await.approved());
        child.cancel.store(false, Ordering::Relaxed);
        child.live.lock().unwrap().turn_id = "next".into();
        assert!(!out.full_session_permission());
    }

    #[tokio::test]
    async fn session_permission_keeps_explicit_tool_blocks_and_read_only_gates() {
        let folder = tempfile::tempdir().unwrap();
        let args = serde_json::json!({"path":"blocked.txt", "content":"must not be written"});
        let child = Arc::new(Session::default());
        let mut out = watched_output(&child);
        child.set_session_permission(true);
        out.approvals
            .rules
            .insert("write".into(), crate::approvals::ToolRule::Deny);
        assert_eq!(out.approvals.mode("write"), Approval::Deny);
        assert!(out.full_session_permission());
        let env = wisp_core::ToolEnvAdapter::new(folder.path().to_path_buf(), &out);
        assert!(
            !wisp_tools::run_registered_tool(&wisp_tools::write::WriteTool, &args, &env)
                .await
                .success
        );
        out.approvals.rules.clear();
        out.plan_mode = true;
        assert!(!out.full_session_permission());
        let env = wisp_core::ToolEnvAdapter::new(folder.path().to_path_buf(), &out);
        assert!(
            !wisp_tools::run_registered_tool(&wisp_tools::write::WriteTool, &args, &env)
                .await
                .success
        );
        out.plan_mode = false;
        out.write_locked = true;
        assert!(!out.full_session_permission());
        let env = wisp_core::ToolEnvAdapter::new(folder.path().to_path_buf(), &out);
        assert!(
            !wisp_tools::run_registered_tool(&wisp_tools::write::WriteTool, &args, &env)
                .await
                .success
        );
        assert!(!folder.path().join("blocked.txt").exists());
        out.write_locked = false;
        out.lab_mail = true;
        assert!(!out.full_session_permission());
    }

    #[test]
    fn work_over_many_items_is_followed_as_it_goes() {
        let session = Arc::new(Session::default());
        let out = output(&session, true);
        let task = |id: &str, status: &str, revision: u64, done: usize| {
            serde_json::json!({
                "id": id, "title": id, "instruction": "", "status": status,
                "revision": revision, "completed_units": done, "total_units": 1,
                "failed_units": 0, "log": [], "result": "",
            })
        };
        let progress = |id: &str, revision: u64, phase: &str, tasks: Vec<serde_json::Value>| {
            serde_json::json!({
                "id": id, "source": "map_items", "title": "Read the papers",
                "model": "m", "started_at_ms": revision as i64, "revision": revision,
                "phase": phase, "total": 2, "tasks": tasks, "summary": "",
            })
        };
        // Something else shown by a tool is not work over items.
        out.tool_presentation("mcp_app", &serde_json::json!({}), None);
        assert!(session.live.lock().unwrap().swarm.is_none());
        out.tool_presentation(
            wisp_dto::SWARM_PRESENTATION,
            &progress(
                "s1",
                1,
                "running",
                vec![task("a", "queued", 0, 0), task("b", "queued", 0, 0)],
            ),
            None,
        );
        // A live update carries the tasks that changed.
        out.tool_presentation(
            wisp_dto::SWARM_PRESENTATION,
            &progress("s1", 2, "running", vec![task("a", "completed", 1, 1)]),
            None,
        );
        let swarm = session.live.lock().unwrap().swarm.clone().unwrap();
        assert_eq!(swarm.tasks.len(), 2);
        assert_eq!(swarm.tasks[0].status, wisp_dto::SwarmTaskStatus::Completed);
        assert_eq!(swarm.tasks[1].status, wisp_dto::SwarmTaskStatus::Queued);
        // A newer run replaces it.
        out.tool_presentation(
            wisp_dto::SWARM_PRESENTATION,
            &progress("s2", 5, "starting", vec![task("c", "queued", 0, 0)]),
            None,
        );
        let swarm = session.live.lock().unwrap().swarm.clone().unwrap();
        assert_eq!((swarm.id.as_str(), swarm.tasks.len()), ("s2", 1));
    }

    #[tokio::test]
    async fn a_tool_allowed_for_the_conversation_is_not_asked_about_again() {
        let session = Arc::new(Session::default());
        let out = output(&session, false);
        {
            let mut live = session.live.lock().unwrap();
            live.tool = "write".into();
            live.allowed_tools.insert("write".into());
        }
        assert!(matches!(
            out.confirm_decision_async(&tool_question("write")).await,
            ConfirmDecision::Approved
        ));
        assert!(session.live.lock().unwrap().approvals.is_empty());
        // A different question about the same tool still reaches the user,
        // and so does the standard question about another tool.
        for (tool, message) in [
            ("write", "This command deletes files. Run it?".to_string()),
            ("shell", tool_question("shell")),
        ] {
            session.live.lock().unwrap().tool = tool.into();
            let asked = out.confirm_decision_async(&message);
            tokio::pin!(asked);
            tokio::select! { _ = &mut asked => panic!("must wait"), _ = tokio::task::yield_now() => {} }
            assert_eq!(session.live.lock().unwrap().approvals.len(), 1);
            session.live.lock().unwrap().approvals.clear();
        }
    }

    #[test]
    fn full_access_stops_asking_and_usage_adds_up_over_a_turn() {
        let session = Arc::new(Session::default());
        let out = output(&session, true);
        assert!(!out.force_ask_mutations() && out.approval_bypass());
        // Dangerous commands are a separate switch that stays off.
        assert!(!out.danger_auto_approve());
        out.usage(1, 100, 20, 5, 40, 900, 64_000, Default::default());
        out.usage(2, 150, 30, 0, 90, 1_200, 64_000, Default::default());
        assert_eq!(
            session.live.lock().unwrap().usage,
            Some(TokenUsage {
                input: 250,
                output: 50,
                reasoning: 5,
                cached: 130,
                context_tokens: 1_200,
                max_context: 64_000,
            })
        );
        // The latest request's split is kept, with the window it fills.
        let split = wisp_core::ContextUsage {
            system_prompt: 300,
            tool_definitions: 500,
            conversation: 400,
            ..Default::default()
        };
        out.usage(3, 10, 1, 0, 0, 1_200, 64_000, split);
        let kept = session.live.lock().unwrap().context.clone().unwrap();
        assert_eq!((kept.usage, kept.max_context), (split, 64_000));
    }

    #[test]
    fn a_retried_request_drops_what_it_streamed_and_says_so_until_the_model_answers() {
        use wisp_core::{StreamRecovery, StreamRecoveryKind, StreamRecoveryPhase};
        use wisp_dto::native_conversations::{StreamRecoveryCause, StreamRecoveryPhase as Shown};
        let session = Arc::new(Session::default());
        let out = output(&session, false);
        out.assistant_text("Kept. ");
        out.reasoning("weighing it");
        // The attempt that is cut streamed more of both.
        out.assistant_text("Half an ans");
        out.reasoning(" and");
        let mut recovery = StreamRecovery {
            phase: StreamRecoveryPhase::Waiting,
            kind: StreamRecoveryKind::Stream,
            attempt: 1,
            max_attempts: 5,
            retry_in: std::time::Duration::from_millis(1_000),
            error: "stream ended without completion".into(),
            discarded_text_bytes: "Half an ans".len(),
            discarded_reasoning_bytes: " and".len(),
        };
        out.stream_recovery(&recovery);
        {
            let live = session.live.lock().unwrap();
            assert_eq!(
                (live.draft.as_str(), live.reasoning.as_str()),
                ("Kept. ", "weighing it")
            );
            let shown = live.recovery.clone().unwrap();
            assert_eq!(shown.phase, Shown::Waiting);
            assert_eq!(shown.cause, StreamRecoveryCause::Stream);
            assert_eq!(
                (shown.attempt, shown.max_attempts, shown.retry_in_ms),
                (1, 5, 1_000)
            );
            assert_eq!(shown.error, "stream ended without completion");
        }
        recovery.phase = StreamRecoveryPhase::Reconnecting;
        recovery.retry_in = std::time::Duration::ZERO;
        recovery.discarded_text_bytes = 0;
        out.stream_recovery(&recovery);
        assert_eq!(
            session
                .live
                .lock()
                .unwrap()
                .recovery
                .as_ref()
                .map(|r| r.phase),
            Some(Shown::Reconnecting)
        );
        // Reconnecting takes nothing more off the draft.
        assert_eq!(session.live.lock().unwrap().draft, "Kept. ");
        // The model says something again: the state goes.
        out.assistant_text("The whole answer");
        assert!(session.live.lock().unwrap().recovery.is_none());
        assert_eq!(session.live.lock().unwrap().recovered_after, None);
        assert_eq!(session.live.lock().unwrap().draft, "Kept. The whole answer");
        // A request refused and then let through says so until it is.
        recovery.kind = StreamRecoveryKind::Request;
        recovery.phase = StreamRecoveryPhase::Waiting;
        out.stream_recovery(&recovery);
        assert_eq!(
            session
                .live
                .lock()
                .unwrap()
                .recovery
                .as_ref()
                .map(|r| r.cause),
            Some(StreamRecoveryCause::Request)
        );
        recovery.phase = StreamRecoveryPhase::Recovered;
        out.stream_recovery(&recovery);
        assert!(session.live.lock().unwrap().recovery.is_none());
        assert_eq!(session.live.lock().unwrap().recovered_after, Some(1));
        out.assistant_text(" resumed");
        assert_eq!(session.live.lock().unwrap().recovered_after, Some(1));
        recovery.phase = StreamRecoveryPhase::Waiting;
        out.stream_recovery(&recovery);
        assert_eq!(session.live.lock().unwrap().recovered_after, None);
    }

    #[test]
    fn a_turns_artifacts_are_shown_after_its_last_tool_call() {
        let asked = |ids: &[&str]| {
            let mut message = Message::assistant("");
            message.tool_calls = ids
                .iter()
                .map(|id| wisp_llm::ToolCall {
                    id: (*id).into(),
                    kind: "function".into(),
                    function: wisp_llm::FunctionCall {
                        name: "python".into(),
                        arguments: "{}".into(),
                    },
                })
                .collect();
            message
        };
        let turn = [
            Message::user("plot it"),
            asked(&["c1", "c2"]),
            Message::tool("c1", "python", "ok"),
            Message::tool("c2", "write", "ok"),
            Message::assistant("Done."),
        ];
        assert_eq!(last_call(&turn).as_deref(), Some("c2"));
        // A call whose result never came is still the turn's last.
        assert_eq!(last_call(&turn[..2]).as_deref(), Some("c2"));
        // A turn without tool calls has none to show its files after.
        assert_eq!(
            last_call(&[Message::user("hi"), Message::assistant("Hello")]),
            None
        );
        // The event reads back as it was written.
        let event = ArtifactsEvent {
            kind: ARTIFACTS_EVENT.into(),
            call_id: "c2".into(),
            versions: vec!["v1".into()],
        };
        let saved = serde_json::to_string(&event).unwrap();
        assert!(saved.starts_with(r#"{"kind":"ServerArtifacts""#), "{saved}");
        assert_eq!(
            serde_json::from_str::<ArtifactsEvent>(&saved).unwrap(),
            event
        );
    }
}
