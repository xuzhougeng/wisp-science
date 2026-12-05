//! What the model is sent: a conversation's saved working set, as rows.
//!
//! The transcript shows everything that was said. The model is sent less
//! once a conversation has been compacted (a summary stands in for the
//! older turns) and more than the transcript shows (the instructions it
//! works under). This reads the working set as it is saved, so a part of
//! the instructions that is refreshed when a turn starts shows as it was
//! for the last turn.

use wisp_llm::{Message, Role};

/// As much of one message as a row carries; the size is of the whole.
const TEXT_LIMIT: usize = 16_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelView {
    pub rows: Vec<ModelViewRow>,
    /// Characters of every message together, tool calls included.
    pub chars: usize,
    /// Older turns have been replaced by a summary.
    pub compacted: bool,
    /// The working set's estimated tokens by kind, as the WebView's
    /// context usage splits them. Tool definitions are made when a turn
    /// starts and are not saved, so they are not counted here.
    pub breakdown: wisp_core::ContextUsage,
    /// Which compaction the working set is from: 0 before any. Undoing
    /// a compaction names the one that was looked at.
    pub epoch: i64,
    /// Saved epoch lineage; includes repairs and new-discussion boundaries.
    pub epochs: Vec<wisp_dto::ContextEpochDto>,
    /// Actual user turns retained in the working set, excluding checkpoints.
    pub kept_turns: usize,
    /// Current model's window, used for estimates when no request split remains.
    pub context_window: usize,
    /// An external agent owns this context; native health advice does not apply.
    pub acp: bool,
    /// What the latest request of a Wisp turn was made of, tool
    /// definitions included. Counts can be restored after restart when the
    /// saved working-set digest and epoch match; otherwise `breakdown` stands
    /// alone. ACP conversations do not use native request statistics.
    pub sent: Option<SentContext>,
}

/// The WebView's context usage: the latest request's estimated tokens by
/// kind, as `wisp-core` counted them for the request itself (provider
/// calibrated, tool schemas at their fixed estimate), with what each kind
/// holds and, for tools, which tools and where they come from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentContext {
    pub usage: wisp_core::ContextUsage,
    /// The text and tools behind each kind but the conversation, read from
    /// the agent when its turn ended; empty while the first turn runs.
    pub details: wisp_core::ContextUsageDetails,
    /// The model's context window; 0 when it is not known.
    pub max_context: usize,
    /// Counts restored from a saved request, without its in-memory tool/text details.
    pub restored: bool,
}

/// What a turn's agent sends, read once the turn is over: its context and
/// tools as the WebView's usage panel reads its live agent. The latest
/// request's own split, reported while the turn ran, is kept; an agent
/// that made no request gives its own estimate.
pub(crate) fn kept(previous: Option<SentContext>, agent: &wisp_core::Agent) -> SentContext {
    let (schemas, origins) = agent.tools.schemas_with_origins();
    let details = agent.ctx.context_usage_details(&schemas, &origins);
    match previous {
        Some(sent) if sent.usage.total() > 0 => SentContext { details, ..sent },
        _ => SentContext {
            usage: agent.ctx.context_usage(&schemas, &origins),
            details,
            max_context: agent.ctx.max_context,
            restored: false,
        },
    }
}

const SAVED_CONTEXT_KIND: &str = "NativeContextUsage";

/// Counts only: never persist another copy of instructions or tool schemas.
/// The digest binds them to the exact saved working set and its context epoch.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedContext {
    kind: String,
    version: u8,
    epoch: i64,
    working_set_hash: String,
    usage: wisp_core::ContextUsage,
    turn: crate::output::TokenUsage,
}

fn working_set_hash(messages: &[Message]) -> anyhow::Result<String> {
    Ok(wisp_store::canonical_json_sha256(&serde_json::to_value(messages)?).1)
}

pub(crate) async fn save_request(
    store: &wisp_store::Store,
    session: &str,
    sent: &SentContext,
    turn: &crate::output::TokenUsage,
) -> anyhow::Result<()> {
    let saved = SavedContext {
        kind: SAVED_CONTEXT_KIND.into(),
        version: 1,
        epoch: store.frame_head_epoch(session).await?,
        working_set_hash: working_set_hash(&store.load_messages(session).await?)?,
        usage: sent.usage,
        turn: turn.clone(),
    };
    let seq = store.next_session_ui_event_seq(session).await?;
    store
        .append_session_ui_event(session, seq, &serde_json::to_string(&saved)?)
        .await?;
    Ok(())
}

fn saved_request(
    events: &[String],
    epoch: i64,
    hash: &str,
) -> Option<(SentContext, crate::output::TokenUsage)> {
    for raw in events.iter().rev() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        if value.get("kind").and_then(|kind| kind.as_str()) == Some("Usage") {
            return None;
        }
        if value.get("kind").and_then(|kind| kind.as_str()) != Some(SAVED_CONTEXT_KIND) {
            continue;
        }
        // The newest record is authoritative: a mismatch cannot fall back to
        // an older request that happens to have the same epoch or digest.
        let saved: SavedContext = serde_json::from_value(value).ok()?;
        if saved.version != 1 || saved.epoch != epoch || saved.working_set_hash != hash {
            return None;
        }
        return Some((
            SentContext {
                usage: saved.usage,
                details: Default::default(),
                max_context: saved.turn.max_context,
                restored: true,
            },
            saved.turn,
        ));
    }
    None
}

pub(crate) async fn restore_request(
    store: &wisp_store::Store,
    session: &str,
    messages: &[Message],
    epoch: i64,
) -> anyhow::Result<Option<(SentContext, crate::output::TokenUsage)>> {
    if crate::acp_turn::chosen(store, session).await?.is_some() {
        return Ok(None);
    }
    Ok(saved_request(
        &store.load_session_ui_events(session).await?,
        epoch,
        &working_set_hash(messages)?,
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelViewRow {
    pub kind: ModelRowKind,
    /// The tool, for a tool's result.
    pub tool: Option<String>,
    /// The tools an assistant message asked for.
    pub calls: Vec<String>,
    /// The message's text, cut when very long.
    pub text: String,
    /// How long the whole message is, in characters.
    pub chars: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelRowKind {
    /// The instructions the model works under.
    System,
    /// The summary that stands in for compacted turns.
    Summary,
    User,
    Assistant,
    Tool,
}

/// Splits the saved working set into the kinds the WebView counts: the
/// system prompt, rules and sub-agent definitions in it, skills given to
/// the model, and the conversation.
pub(crate) fn breakdown(messages: &[Message]) -> wisp_core::ContextUsage {
    let mut context = wisp_core::ContextManager::new(usize::MAX / 4);
    context.messages = messages.to_vec();
    context.context_usage(&[], &[])
}

pub(crate) fn fold(messages: &[Message]) -> ModelView {
    let mut view = ModelView {
        breakdown: breakdown(messages),
        kept_turns: messages
            .iter()
            .filter(|message| {
                message.role == Role::User
                    && !wisp_store::is_compaction_checkpoint(&message.content.as_text())
            })
            .count(),
        ..ModelView::default()
    };
    for message in messages {
        let text = message.content.as_text();
        let calls: Vec<String> = message
            .tool_calls
            .iter()
            .map(|call| call.function.name.clone())
            .collect();
        let chars = text.chars().count()
            + message
                .tool_calls
                .iter()
                .map(|call| {
                    call.function.name.chars().count() + call.function.arguments.chars().count()
                })
                .sum::<usize>();
        // A message with nothing in it is not sent as anything to read.
        if chars == 0 {
            continue;
        }
        let kind = match message.role {
            Role::System => ModelRowKind::System,
            Role::User if wisp_store::is_compaction_checkpoint(&text) => ModelRowKind::Summary,
            Role::User => ModelRowKind::User,
            Role::Assistant => ModelRowKind::Assistant,
            Role::Tool => ModelRowKind::Tool,
        };
        view.compacted |= kind == ModelRowKind::Summary;
        view.chars += chars;
        view.rows.push(ModelViewRow {
            kind,
            tool: (message.role == Role::Tool)
                .then(|| message.tool_name.clone())
                .flatten(),
            calls,
            text: clipped(&text),
            chars,
        });
    }
    view
}

fn clipped(text: &str) -> String {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(TEXT_LIMIT).collect();
    match chars.count() {
        0 => kept,
        more => format!("{kept}\n[… {more} more characters]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_llm::{FunctionCall, ToolCall};

    #[test]
    fn saved_request_counts_require_the_exact_working_set_and_latest_epoch() {
        let messages = vec![Message::user("private instructions")];
        let hash = working_set_hash(&messages).unwrap();
        let record = SavedContext {
            kind: SAVED_CONTEXT_KIND.into(),
            version: 1,
            epoch: 2,
            working_set_hash: hash.clone(),
            usage: wisp_core::ContextUsage {
                tool_definitions: 600,
                conversation: 400,
                ..Default::default()
            },
            turn: crate::output::TokenUsage {
                input: 100,
                context_tokens: 1_000,
                max_context: 10_000,
                ..Default::default()
            },
        };
        let saved = serde_json::to_string(&record).unwrap();
        assert!(!saved.contains("private instructions"));
        let mut events = vec![r#"{"kind":"Usage"}"#.into(), saved];
        let (sent, turn) = saved_request(&events, 2, &hash).unwrap();
        assert_eq!(sent.usage.tool_definitions, 600);
        assert!(sent.restored);
        assert_eq!(sent.details, Default::default());
        assert_eq!(turn.input, 100);
        assert!(saved_request(&events, 1, &hash).is_none());
        assert!(saved_request(
            &events,
            2,
            &working_set_hash(&[Message::user("changed")]).unwrap()
        )
        .is_none());
        events.push(r#"{"kind":"NativeContextUsage","version":2}"#.into());
        assert!(saved_request(&events, 2, &hash).is_none());
        events.pop();
        events.push(r#"{"kind":"Usage","input":20}"#.into());
        assert!(saved_request(&events, 2, &hash).is_none());
        assert!(saved_request(&["old event".into()], 2, &hash).is_none());
    }

    #[test]
    fn the_working_set_is_split_by_kind_without_tool_definitions() {
        let messages = [
            Message::system("You are Wisp. ".repeat(40)),
            Message::user("count the reads ".repeat(20)),
            Message::assistant("Counted."),
        ];
        let split = breakdown(&messages);
        assert!(split.system_prompt > 0);
        assert!(split.conversation > 0);
        // Made when a turn starts, so not in what is saved.
        assert_eq!(split.tool_definitions, 0);
        assert_eq!(split.mcp_dynamic_tools, 0);
        assert_eq!(fold(&messages).breakdown, split);
        assert_eq!(breakdown(&[]), wisp_core::ContextUsage::default());
    }

    #[test]
    fn the_working_set_is_rows_with_their_sizes() {
        let mut calling = Message::assistant("Counting.");
        calling.tool_calls = vec![ToolCall {
            id: "c1".into(),
            kind: "function".into(),
            function: FunctionCall {
                name: "shell".into(),
                arguments: r#"{"cmd":"wc"}"#.into(),
            },
        }];
        let mut silent = Message::assistant("");
        silent.tool_calls = calling.tool_calls.clone();
        let messages = [
            Message::system("You are Wisp."),
            Message::user("count the reads"),
            calling,
            Message::tool("c1", "shell", "400 reads.fq"),
            // Said nothing and asked for nothing: not a row.
            Message::assistant(""),
            // Asked for a tool without saying anything: still sent.
            silent,
            Message::tool("c1", "read", "é".repeat(TEXT_LIMIT + 5)),
        ];
        let view = fold(&messages);
        let kinds: Vec<_> = view.rows.iter().map(|row| row.kind).collect();
        assert_eq!(
            kinds,
            [
                ModelRowKind::System,
                ModelRowKind::User,
                ModelRowKind::Assistant,
                ModelRowKind::Tool,
                ModelRowKind::Assistant,
                ModelRowKind::Tool,
            ]
        );
        assert!(!view.compacted);
        assert_eq!(view.rows[0].text, "You are Wisp.");
        // An assistant message counts what it said and what it asked for.
        assert_eq!(view.rows[2].calls, ["shell"]);
        assert_eq!(view.rows[2].chars, 9 + 5 + 12);
        assert_eq!(view.rows[3].tool.as_deref(), Some("shell"));
        assert_eq!(view.rows[4].text, "");
        assert_eq!(view.rows[4].chars, 5 + 12);
        // A very long result is cut in the row and whole in the count.
        let long = &view.rows[5];
        assert_eq!(long.chars, TEXT_LIMIT + 5);
        assert!(long.text.ends_with("\n[… 5 more characters]"));
        assert_eq!(
            view.chars,
            view.rows.iter().map(|row| row.chars).sum::<usize>()
        );
        assert_eq!(fold(&[]), ModelView::default());
    }

    #[test]
    fn a_compacted_conversation_shows_the_summary_that_stands_in() {
        let view = fold(&[
            Message::system("You are Wisp."),
            Message::user("[context summary checkpoint]\nThe reads were counted: 100."),
            Message::user("and the adapters?"),
        ]);
        let kinds: Vec<_> = view.rows.iter().map(|row| row.kind).collect();
        assert_eq!(
            kinds,
            [
                ModelRowKind::System,
                ModelRowKind::Summary,
                ModelRowKind::User
            ]
        );
        assert!(view.compacted);
        assert_eq!(view.kept_turns, 1);
    }
}
