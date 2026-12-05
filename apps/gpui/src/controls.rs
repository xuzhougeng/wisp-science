//! Wording and small decisions for the conversation's controls: reasoning
//! effort, token usage, approvals and the model's questions. No graphics.
use crate::i18n::tr;
use wisp_dto::{PendingToolApproval, native_conversations::Item};
use wisp_server::desktop::{
    RuntimeLanguage, RuntimeRow, RuntimeState, TokenUsage, TurnRef, TurnTokens, tool_question,
};

/// An interpreter the conversation keeps, as its chip reads: the language,
/// its version when known, and what it is doing.
pub fn runtime_label(row: &RuntimeRow) -> String {
    let language = match row.language {
        RuntimeLanguage::Python => "Python",
        RuntimeLanguage::R => "R",
    };
    let state = match row.state {
        RuntimeState::Starting => tr("starting"),
        RuntimeState::Ready => tr("ready"),
        RuntimeState::Busy => tr("running"),
        RuntimeState::Stopping => tr("stopping"),
        RuntimeState::Stopped => tr("stopped"),
    };
    match &row.version {
        Some(version) if !version.trim().is_empty() => {
            format!("{language} {} · {state}", version.trim())
        }
        _ => format!("{language} · {state}"),
    }
}

/// The SSH host an interpreter runs on, by alias; `None` is this computer.
pub fn runtime_host(row: &RuntimeRow) -> Option<&str> {
    row.context.strip_prefix("ssh:")
}

/// An interpreter's chip above the composer: what [`runtime_label`] says,
/// and the host it runs on when that is not this computer.
pub fn runtime_chip_label(row: &RuntimeRow) -> String {
    match runtime_host(row) {
        Some(host) => crate::i18n::fill(tr("{} · on {}"), &[&runtime_label(row), &host]),
        None => runtime_label(row),
    }
}

/// What the chip says when pointed at: where the interpreter is, how much
/// it holds, and why it stopped.
pub fn runtime_detail(row: &RuntimeRow, now: i64) -> String {
    let mut parts = Vec::new();
    if let Some(path) = row.interpreter.as_deref().filter(|path| !path.is_empty()) {
        parts.push(path.to_owned());
    }
    if let Some(pid) = row.process_id {
        parts.push(crate::i18n::fill(tr("PID {}"), &[&pid]));
    }
    if row.generation > 0 {
        parts.push(crate::i18n::fill(tr("generation {}"), &[&row.generation]));
    }
    if let Some(bytes) = row.memory_bytes {
        parts.push(crate::i18n::fill(
            tr("{} in memory"),
            &[&crate::files::size_label(bytes)],
        ));
    }
    if row.started_at_ms > 0 {
        let started = crate::home::age(now, row.started_at_ms as i64);
        parts.push(crate::i18n::fill(tr("started {}"), &[&started]));
    }
    if row.last_activity_at_ms > row.started_at_ms {
        let ran = crate::home::age(now, row.last_activity_at_ms as i64);
        parts.push(crate::i18n::fill(tr("last ran code {}"), &[&ran]));
    }
    if let Some(error) = row.last_error.as_deref().filter(|text| !text.is_empty()) {
        parts.push(error.to_owned());
    }
    if parts.is_empty() {
        return tr("Kept between tool calls, with its variables").into();
    }
    parts.join(" · ")
}

/// What the chip's button does, and its tooltip. A stopped interpreter can
/// only be taken off the list; one that is going down can only be waited for.
pub fn runtime_action(row: &RuntimeRow) -> Option<(&'static str, &'static str)> {
    match row.state {
        RuntimeState::Stopped => Some((
            tr("Dismiss"),
            tr("Take it off the list; the next call starts a fresh one"),
        )),
        RuntimeState::Stopping => None,
        _ => Some((
            tr("Stop"),
            tr("Stop this interpreter; what it has in memory is lost, files stay"),
        )),
    }
}

/// Reasoning efforts in the order they are offered. The ids are the host's.
pub const EFFORTS: [(&str, &str); 9] = [
    ("", "Default"),
    ("none", "None"),
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
    ("ultra", "Ultra"),
];

pub fn effort_label(id: &str) -> &str {
    EFFORTS
        .iter()
        .find(|(effort, _)| *effort == id)
        .map_or(id, |(_, label)| tr(label))
}

pub fn offered_efforts(gateway: Option<&[String]>) -> Vec<&str> {
    match gateway {
        Some(levels) => std::iter::once("")
            .chain(levels.iter().map(String::as_str))
            .collect(),
        None => EFFORTS.iter().map(|(id, _)| *id).collect(),
    }
}

/// A token count short enough for a status line: 950, 19.8k, 1.2M.
pub fn compact(count: u64) -> String {
    match count {
        0..=999 => count.to_string(),
        1_000..=999_949 => format!("{:.1}k", count as f64 / 1_000.0),
        _ => format!("{:.1}M", count as f64 / 1_000_000.0),
    }
}

/// What the latest turn cost, leaving out parts that were zero.
pub fn usage_line(usage: &TokenUsage) -> String {
    let mut parts = vec![
        crate::i18n::fill(tr("Input {}"), &[&compact(usage.input)]),
        crate::i18n::fill(tr("output {}"), &[&compact(usage.output)]),
    ];
    if usage.reasoning > 0 {
        parts.push(crate::i18n::fill(
            tr("thinking {}"),
            &[&compact(usage.reasoning)],
        ));
    }
    if usage.cached > 0 {
        parts.push(crate::i18n::fill(
            tr("cached {}"),
            &[&compact(usage.cached)],
        ));
    }
    crate::i18n::fill(tr("{} tokens"), &[&parts.join(" · ")])
}

/// What the turn an answer closes used, once the turn is saved: shown
/// under the turn's last answer only, and only when the turn is still the
/// one the numbers were read for.
pub fn turn_tokens_at<'a>(
    rows: &[Item],
    index: usize,
    tokens: &'a [TurnTokens],
) -> Option<&'a TurnTokens> {
    let row = rows.get(index)?;
    if row.role != "assistant" || row.text.trim().is_empty() {
        return None;
    }
    let answered_later = rows[index + 1..]
        .iter()
        .take_while(|row| row.role != "user")
        .any(|row| row.role == "assistant" && !row.text.trim().is_empty());
    if answered_later {
        return None;
    }
    let turn = turn_of(rows, index)?;
    tokens
        .iter()
        .find(|tokens| tokens.from_end == turn.from_end && tokens.text == turn.text)
}

/// A saved turn's usage in the words of the latest turn's line.
pub fn turn_tokens_line(tokens: &TurnTokens) -> String {
    usage_line(&TokenUsage {
        input: tokens.input,
        output: tokens.output,
        reasoning: tokens.reasoning,
        cached: tokens.cached,
        ..TokenUsage::default()
    })
}

/// How full the model's context is, as a whole percentage. A context that
/// holds anything at all is never shown as 0%.
pub fn context_percent(usage: &TokenUsage) -> Option<u8> {
    if usage.max_context == 0 {
        return None;
    }
    let percent = usage.context_tokens as f64 * 100.0 / usage.max_context as f64;
    Some(if usage.context_tokens > 0 {
        percent.round().clamp(1.0, 100.0) as u8
    } else {
        0
    })
}

/// Only the registry's standard question can be answered for the whole
/// conversation; the host refuses anything else.
pub fn can_allow_for_conversation(approval: &PendingToolApproval) -> bool {
    approval.message == tool_question(&approval.tool)
}

/// A question the model asked through `ask_user`.
pub use wisp_dto::QuestionCard as Question;

/// Reads the question out of an `ask_user` row. A call that failed or whose
/// result is not the card body is left to show as an ordinary tool row.
pub fn question(item: &Item) -> Option<Question> {
    if item.role != "tool"
        || item.tool_name.as_deref() != Some("ask_user")
        || item.ok == Some(false)
    {
        return None;
    }
    let body: serde_json::Value = serde_json::from_str(&item.text).ok()?;
    let question = body.get("question")?.as_str()?.trim();
    if question.is_empty() {
        return None;
    }
    let options = body
        .get("options")
        .and_then(|options| options.as_array())
        .map(|options| {
            options
                .iter()
                .filter_map(|option| {
                    let label = option.get("label")?.as_str()?.trim();
                    let description = option
                        .get("description")
                        .and_then(|d| d.as_str())
                        .unwrap_or_default()
                        .trim();
                    (!label.is_empty()).then(|| wisp_dto::QuestionOption {
                        label: label.to_owned(),
                        description: description.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut card = wisp_dto::parse_question_card(&body);
    card.question = question.to_owned();
    card.options = options;
    // Older built-in cards have no source; they answer with a new message.
    if body.get("source").is_none() {
        card.source = wisp_dto::PlanSource::Native;
    }
    Some(card)
}

/// Whether the question in row `index` is still waiting: it is the last thing
/// said, and the turn that asked it has ended.
/// The user message the transcript row at `index` belongs to: the row itself,
/// or the nearest user message above it. It is named the way the host wants
/// it, by how many user messages follow and what it says, so a transcript
/// that changed since cannot be cut in the wrong place.
pub fn turn_of(rows: &[Item], index: usize) -> Option<TurnRef> {
    let owner = rows
        .get(..=index)?
        .iter()
        .rposition(|row| row.role == "user")?;
    Some(TurnRef {
        from_end: rows[owner + 1..]
            .iter()
            .filter(|row| row.role == "user")
            .count(),
        text: rows[owner].text.clone(),
    })
}

/// The row whose actions stay shown: the latest one that is a message, not
/// the line saying the conversation was compacted after it, nor an answer
/// with no text (it draws nothing).
pub fn latest_message(rows: &[Item]) -> Option<usize> {
    rows.iter().rposition(|row| {
        row.role != "compaction" && !(row.role == "assistant" && row.text.trim().is_empty())
    })
}

pub fn awaiting_answer(rows: &[Item], index: usize, running: bool) -> bool {
    let Some(card) = rows.get(index).and_then(question) else {
        return false;
    };
    if card.state != wisp_dto::QuestionState::Pending {
        return false;
    }
    if card.source == wisp_dto::PlanSource::Acp {
        return running && card.request_id.is_some();
    }
    !running
        && rows[index + 1..].iter().all(|row| {
            // Compacting the conversation since is not an answer either.
            (row.role == "assistant" && row.text.trim().is_empty()) || row.role == "compaction"
        })
}

/// ACP answers resolve a pending tool call while its turn is still running.
pub fn pending_acp_question(rows: &[Item], running: bool) -> Option<Question> {
    rows.iter().enumerate().rev().find_map(|(index, row)| {
        let card = question(row)?;
        (card.source == wisp_dto::PlanSource::Acp && awaiting_answer(rows, index, running))
            .then_some(card)
    })
}

/// What approving a plan sends when nothing else is typed. The WebView's.
pub const APPROVE_PLAN: &str = "Approve and execute";

/// How the plan tool's question to start a fresh plan begins. The same
/// words as `wisp_tools::plan::PLAN_APPROVAL_PREFIX`.
const PLAN_APPROVAL: &str = "[plan-approval]\n";

/// The steps of a plan the model asks to start on, read from its approval
/// question. `None` for any other question.
pub fn plan_approval(message: &str) -> Option<Vec<String>> {
    let payload = message.strip_prefix(PLAN_APPROVAL)?;
    Some(
        wisp_dto::execution_plan::parse_plan_steps(payload)
            .into_iter()
            .map(|step| step.content)
            .collect(),
    )
}

/// The prefix of the question a tool asks before a picture larger than a
/// model takes is sent to it smaller (`wisp_tools::image`).
const IMAGE_RESIZE: &str = "IMAGE_RESIZE_CONFIRM:";

/// The picture a resize question is about, read from it. `None` for any
/// other question.
pub fn image_resize(message: &str) -> Option<&str> {
    let rest = message.strip_prefix(IMAGE_RESIZE)?;
    Some(rest.rsplit_once(": ").map_or(rest, |(_, path)| path).trim())
}

/// The steps of the working plan the model updated in this row.
pub fn execution_steps(item: &Item) -> Option<&[wisp_dto::execution_plan::PlanStep]> {
    item.plan_steps.as_deref().filter(|steps| !steps.is_empty())
}

/// How far the latest working plan has come: steps done of the steps that
/// still count, and the one being worked on or next. Nothing when there is
/// no plan or every step that counts is done.
#[derive(Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

pub fn plan_progress(rows: &[Item]) -> Option<Progress> {
    use wisp_dto::execution_plan::PlanStatus;
    let steps = rows.iter().rev().find_map(execution_steps)?;
    let counted: Vec<_> = steps
        .iter()
        .filter(|step| step.status != PlanStatus::Cancelled)
        .collect();
    let done = counted
        .iter()
        .filter(|step| step.status == PlanStatus::Done)
        .count();
    if done == counted.len() {
        return None;
    }
    let current = counted
        .iter()
        .find(|step| step.status == PlanStatus::Running)
        .or_else(|| {
            counted
                .iter()
                .find(|step| step.status == PlanStatus::Pending)
        })
        .map(|step| {
            step.content
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned()
        });
    Some(Progress {
        done,
        total: counted.len(),
        current,
    })
}

/// The steps of a plan the model submitted, with whether each is done.
pub fn plan_steps(item: &Item) -> Option<Vec<(String, wisp_dto::PlanStatus)>> {
    let proposal = item.proposal.as_ref()?;
    let steps: Vec<_> = proposal
        .entries
        .iter()
        .filter(|entry| !entry.content.trim().is_empty())
        .map(|entry| (entry.content.trim().to_owned(), entry.status))
        .collect();
    (!steps.is_empty()).then_some(steps)
}

/// Whether the plan in row `index` is the one waiting for a decision: the
/// conversation is still planning, the turn has ended, and nothing has been
/// asked or proposed since.
pub fn awaiting_approval(rows: &[Item], index: usize, running: bool, planning: bool) -> bool {
    planning
        && !running
        && rows.get(index).and_then(plan_steps).is_some()
        && rows[index + 1..]
            .iter()
            .all(|row| row.role != "user" && plan_steps(row).is_none())
}

/// The end of what the model is thinking, short enough to sit above the
/// composer. Whole lines only, so it does not start mid-sentence.
pub fn thinking_tail(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = &text[start..];
    match tail.split_once('\n') {
        Some((_, rest)) if !rest.trim().is_empty() => format!("…\n{}", rest.trim_start()),
        _ => format!("…{tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interpreter_chip_says_what_it_is_doing_and_what_can_be_done() {
        let mut row = RuntimeRow {
            id: "r1".into(),
            language: RuntimeLanguage::Python,
            context: "local".into(),
            state: RuntimeState::Ready,
            interpreter: Some("/opt/py/bin/python3".into()),
            version: Some(" 3.12.4 ".into()),
            memory_bytes: Some(3 * 1024 * 1024),
            last_error: None,
            process_id: Some(4242),
            generation: 2,
            started_at_ms: 1_700_000_000_000,
            last_activity_at_ms: 1_700_000_000_000,
        };
        let now = 1_700_000_600;
        assert_eq!(runtime_label(&row), "Python 3.12.4 · ready");
        // On this computer the chip says no more; on a host it names it.
        assert_eq!(runtime_host(&row), None);
        assert_eq!(runtime_chip_label(&row), "Python 3.12.4 · ready");
        row.context = "ssh:gpu".into();
        assert_eq!(runtime_host(&row), Some("gpu"));
        assert_eq!(runtime_chip_label(&row), "Python 3.12.4 · ready · on gpu");
        row.context = "local".into();
        // Started and not run since: no second time.
        assert_eq!(
            runtime_detail(&row, now),
            "/opt/py/bin/python3 · PID 4242 · generation 2 · 3.0 MB in memory · started 10 min ago"
        );
        row.last_activity_at_ms = 1_700_000_540_000;
        assert!(
            runtime_detail(&row, now).ends_with("started 10 min ago · last ran code 1 min ago")
        );
        assert_eq!(runtime_action(&row).unwrap().0, "Stop");
        row.state = RuntimeState::Busy;
        assert_eq!(runtime_label(&row), "Python 3.12.4 · running");
        assert_eq!(runtime_action(&row).unwrap().0, "Stop");
        // Going down: nothing to press.
        row.state = RuntimeState::Stopping;
        assert_eq!(runtime_action(&row), None);
        // Stopped with a reason: it can only be taken off the list.
        row.state = RuntimeState::Stopped;
        row.last_error = Some("killed: out of memory".into());
        assert_eq!(runtime_label(&row), "Python 3.12.4 · stopped");
        assert!(runtime_detail(&row, now).ends_with("killed: out of memory"));
        assert_eq!(runtime_action(&row).unwrap().0, "Dismiss");

        // Before it has said anything about itself.
        let starting = RuntimeRow {
            id: "r2".into(),
            language: RuntimeLanguage::R,
            context: "local".into(),
            state: RuntimeState::Starting,
            interpreter: None,
            version: None,
            memory_bytes: None,
            last_error: None,
            process_id: None,
            generation: 0,
            started_at_ms: 0,
            last_activity_at_ms: 0,
        };
        assert_eq!(runtime_label(&starting), "R · starting");
        assert_eq!(
            runtime_detail(&starting, now),
            "Kept between tool calls, with its variables"
        );
    }
    use serde_json::json;

    fn item(role: &str, tool: Option<&str>, text: &str, ok: Option<bool>) -> Item {
        serde_json::from_value(json!({
            "role": role, "text": text, "tool_name": tool, "input": null,
            "ok": ok, "status": null
        }))
        .unwrap()
    }

    #[test]
    fn a_saved_turns_usage_is_under_its_last_answer_while_it_is_that_turn() {
        let rows = [
            item("user", None, "first", None),
            item("assistant", None, "looking", None),
            item("tool", Some("shell"), "ls", Some(true)),
            item("assistant", None, "answer one", None),
            item("user", None, "second", None),
            item("assistant", None, "answer two", None),
            item("assistant", None, " ", None),
        ];
        let tokens = [
            TurnTokens {
                from_end: 1,
                text: "first".into(),
                input: 19_800,
                output: 35,
                calls: 2,
                ..TurnTokens::default()
            },
            // Read before a new message was sent: now another turn's place.
            TurnTokens {
                from_end: 0,
                text: "earlier".into(),
                input: 5,
                output: 5,
                calls: 1,
                ..TurnTokens::default()
            },
        ];
        let at = |index| turn_tokens_at(&rows, index, &tokens).map(|tokens| tokens.input);
        // The turn's last answer, not the one before it or the question.
        assert_eq!(at(3), Some(19_800));
        assert_eq!(at(1), None);
        assert_eq!(at(0), None);
        // A blank answer after it does not take its place.
        assert_eq!(at(5), None);
        assert_eq!(at(6), None);
        assert_eq!(
            turn_tokens_line(&tokens[0]),
            "Input 19.8k · output 35 tokens"
        );
    }

    #[test]
    fn a_row_names_the_user_message_it_belongs_to() {
        let rows = [
            item("assistant", None, "hello", None),
            item("user", None, "first", None),
            item("assistant", None, "thinking", None),
            item("tool", Some("shell"), "ls", Some(true)),
            item("assistant", None, "answer one", None),
            item("user", None, "second", None),
            item("assistant", None, "answer two", None),
        ];
        let named = |index| turn_of(&rows, index).map(|turn| (turn.from_end, turn.text));
        // Nothing was asked yet above the greeting.
        assert_eq!(named(0), None);
        for index in 1..=4 {
            assert_eq!(named(index), Some((1, "first".into())), "row {index}");
        }
        assert_eq!(named(5), Some((0, "second".into())));
        assert_eq!(named(6), Some((0, "second".into())));
        assert_eq!(named(7), None);
    }

    fn ask(body: serde_json::Value) -> Item {
        item("tool", Some("ask_user"), &body.to_string(), Some(true))
    }

    #[test]
    fn efforts_are_exactly_the_ones_the_host_accepts() {
        let ids: Vec<_> = EFFORTS.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, wisp_server::desktop::EFFORTS);
        assert_eq!(effort_label(""), "Default");
        assert_eq!(effort_label("xhigh"), "Extra high");
        assert_eq!(effort_label("adaptive"), "adaptive");
        assert_eq!(offered_efforts(Some(&[])), [""]);
        assert_eq!(
            offered_efforts(Some(&["low".into(), "adaptive".into()])),
            ["", "low", "adaptive"]
        );
        assert_eq!(offered_efforts(None), ids);
    }

    #[test]
    fn usage_reads_at_a_glance() {
        assert_eq!(compact(0), "0");
        assert_eq!(compact(950), "950");
        assert_eq!(compact(19_840), "19.8k");
        assert_eq!(compact(1_250_000), "1.2M");
        let mut usage = TokenUsage {
            input: 19_840,
            output: 35,
            context_tokens: 2_560,
            max_context: 64_000,
            ..Default::default()
        };
        assert_eq!(usage_line(&usage), "Input 19.8k · output 35 tokens");
        assert_eq!(context_percent(&usage), Some(4));
        usage.reasoning = 45;
        usage.cached = 17_000;
        assert_eq!(
            usage_line(&usage),
            "Input 19.8k · output 35 · thinking 45 · cached 17.0k tokens"
        );
        // Nearly empty is still not empty; over-full is capped.
        usage.context_tokens = 10;
        assert_eq!(context_percent(&usage), Some(1));
        usage.context_tokens = 90_000;
        assert_eq!(context_percent(&usage), Some(100));
        usage.context_tokens = 0;
        assert_eq!(context_percent(&usage), Some(0));
        usage.max_context = 0;
        assert_eq!(context_percent(&usage), None);
    }

    #[test]
    fn only_the_standard_question_can_be_allowed_for_the_conversation() {
        let approval = |message: &str| PendingToolApproval {
            approval_id: "a".into(),
            frame_id: "s".into(),
            message: message.into(),
            tool: "write".into(),
            preview: String::new(),
        };
        assert!(can_allow_for_conversation(&approval("Run tool 'write'?")));
        assert!(!can_allow_for_conversation(&approval("Run tool 'shell'?")));
        assert!(!can_allow_for_conversation(&approval(
            "This command deletes files. Run it?"
        )));
    }

    #[test]
    fn a_question_card_is_read_from_the_tool_result() {
        let asked = ask(json!({
            "v": 1, "question": " Which reference genome? ",
            "options": [
                {"label": "GRCh38", "description": "Current"},
                {"label": " T2T "},
                {"label": ""}
            ],
            "allow_freeform": false, "note": "…"
        }));
        assert_eq!(
            question(&asked),
            Some(Question {
                question: "Which reference genome?".into(),
                options: vec![
                    wisp_dto::QuestionOption {
                        label: "GRCh38".into(),
                        description: "Current".into()
                    },
                    wisp_dto::QuestionOption {
                        label: "T2T".into(),
                        description: String::new()
                    }
                ],
                allow_freeform: false,
                source: wisp_dto::PlanSource::Native,
                request_id: None,
                state: wisp_dto::QuestionState::Pending,
            })
        );
        // Freeform is the default, and options are optional.
        let open = question(&ask(json!({"question": "Why?"}))).unwrap();
        assert!(open.allow_freeform && open.options.is_empty());
        // Not a card: another tool, a failed call, text that is not the body.
        assert!(
            question(&item(
                "tool",
                Some("shell"),
                "{\"question\":\"x\"}",
                Some(true)
            ))
            .is_none()
        );
        assert!(
            question(&item(
                "tool",
                Some("ask_user"),
                "{\"question\":\"x\"}",
                Some(false)
            ))
            .is_none()
        );
        assert!(
            question(&item(
                "tool",
                Some("ask_user"),
                "ask_user error: …",
                Some(true)
            ))
            .is_none()
        );
        assert!(question(&ask(json!({"question": "  "}))).is_none());
    }

    #[test]
    fn a_question_waits_until_something_is_said_after_it() {
        let asked = ask(json!({"question": "Which genome?"}));
        let rows = [item("user", None, "Align these", None), asked.clone()];
        assert!(awaiting_answer(&rows, 1, false));
        // Still being asked while the turn runs.
        assert!(!awaiting_answer(&rows, 1, true));
        assert!(!awaiting_answer(&rows, 0, false));
        assert!(!awaiting_answer(&rows, 5, false));
        let answered = [asked.clone(), item("user", None, "GRCh38", None)];
        assert!(!awaiting_answer(&answered, 0, false));
        // An empty trailing assistant row is not an answer.
        let trailing = [asked.clone(), item("assistant", None, " ", None)];
        assert!(awaiting_answer(&trailing, 0, false));
        // Nor is the line saying the conversation was compacted since.
        let compacted = [asked, item("compaction", None, "{}", None)];
        assert!(awaiting_answer(&compacted, 0, false));
    }

    #[test]
    fn acp_questions_answer_in_the_running_turn_and_reject_closed_cards() {
        let mut body = json!({"source":"acp", "request_id":"ask-1", "question":"Which genome?",
            "options":[{"label":"GRCh38"}], "allow_freeform":false});
        let card = question(&ask(body.clone())).unwrap();
        assert_eq!(card.validate_answer(" GRCh38 "), Ok("GRCh38".into()));
        assert!(card.validate_answer("T2T").is_err());
        assert!(card.validate_answer(" ").is_err());
        let rows = [
            ask(body.clone()),
            item("assistant", None, "Waiting for your decision", None),
        ];
        assert!(awaiting_answer(&rows, 0, true));
        assert!(!awaiting_answer(&rows, 0, false));
        assert_eq!(pending_acp_question(&rows, true), Some(card));
        assert!(pending_acp_question(&rows, false).is_none());
        for state in ["answered", "expired"] {
            body["status"] = json!(state);
            assert!(pending_acp_question(&[ask(body.clone())], true).is_none());
        }
        body["status"] = json!("pending");
        body.as_object_mut().unwrap().remove("request_id");
        assert!(pending_acp_question(&[ask(body)], true).is_none());
        let freeform = question(&ask(json!({"question":"Why?"}))).unwrap();
        assert_eq!(
            freeform.validate_answer(" free text "),
            Ok("free text".into())
        );
    }

    #[test]
    fn the_latest_message_is_not_a_compaction_line_after_it() {
        let rows = [
            item("user", None, "Align these", None),
            item("assistant", None, "Done.", None),
            item("compaction", None, "{}", None),
        ];
        assert_eq!(latest_message(&rows), Some(1));
        assert_eq!(latest_message(&rows[..2]), Some(1));
        assert_eq!(latest_message(&rows[2..]), None);
        assert_eq!(latest_message(&[]), None);
        // Nor is an empty answer after it, which draws nothing.
        let trailing = [
            rows[0].clone(),
            rows[1].clone(),
            item("assistant", None, " ", None),
        ];
        assert_eq!(latest_message(&trailing), Some(1));
        // The turn a compaction line stands after is still the last one.
        assert_eq!(turn_of(&rows, 2).unwrap().from_end, 0);
        assert_eq!(turn_of(&rows, 2).unwrap().text, "Align these");
    }

    #[test]
    fn a_plan_to_approve_is_read_from_its_question() {
        let asked = format!(
            "[plan-approval]\n{}",
            json!({"v": 1, "steps": [
                {"content": "Align the reads", "status": "pending"},
                {"content": "Count and plot", "status": "pending"}
            ]})
        );
        assert_eq!(
            plan_approval(&asked),
            Some(vec![
                "Align the reads".to_owned(),
                "Count and plot".to_owned()
            ])
        );
        assert_eq!(plan_approval("Run tool 'shell'?"), None);
    }

    fn updated(steps: serde_json::Value) -> Item {
        serde_json::from_value(json!({
            "role": "tool", "text": "", "tool_name": "update_plan", "input": null,
            "ok": true, "status": "complete", "plan_steps": steps
        }))
        .unwrap()
    }

    #[test]
    fn the_latest_working_plan_says_how_far_it_has_come() {
        let first = updated(json!([
            {"status": "running", "content": "Align the reads"},
            {"status": "pending", "content": "Count reads per gene"}
        ]));
        let later = updated(json!([
            {"status": "done", "content": "Align the reads"},
            {"status": "cancelled", "content": "Trim adapters"},
            {"status": "pending", "content": "Count reads per gene\nwith featureCounts"},
            {"status": "pending", "content": "Plot"}
        ]));
        let answer = item("assistant", None, "Aligned.", None);
        assert_eq!(
            plan_progress(&[first.clone(), later, answer.clone()]),
            Some(Progress {
                done: 1,
                total: 3,
                current: Some("Count reads per gene".into()),
            })
        );
        assert_eq!(
            plan_progress(&[first]).map(|p| (p.done, p.current)),
            Some((0, Some("Align the reads".into())))
        );
        // Finished, or never planned: nothing to show.
        let finished = updated(json!([
            {"status": "done", "content": "Align the reads"},
            {"status": "cancelled", "content": "Plot"}
        ]));
        assert_eq!(plan_progress(&[finished]), None);
        assert_eq!(plan_progress(&[answer]), None);
    }

    fn proposal(entries: serde_json::Value) -> Item {
        serde_json::from_value(json!({
            "role": "tool", "text": "", "tool_name": "propose_plan", "input": null,
            "ok": true, "status": "complete",
            "proposal": {"entries": entries, "source": "native"}
        }))
        .unwrap()
    }

    #[test]
    fn a_plan_waits_for_a_decision_only_while_it_is_the_latest_word() {
        let plan = proposal(json!([
            {"content": " Align the reads ", "status": "pending", "priority": "high"},
            {"content": "", "status": "pending", "priority": "low"},
            {"content": "Count per gene", "status": "completed", "priority": "medium"}
        ]));
        assert_eq!(
            plan_steps(&plan).unwrap(),
            [
                ("Align the reads".to_string(), wisp_dto::PlanStatus::Pending),
                (
                    "Count per gene".to_string(),
                    wisp_dto::PlanStatus::Completed
                )
            ]
        );
        assert!(plan_steps(&proposal(json!([]))).is_none());
        assert!(plan_steps(&item("tool", Some("shell"), "x", Some(true))).is_none());

        let closing = item("assistant", None, "That is the plan.", None);
        let rows = [plan.clone(), closing];
        assert!(awaiting_approval(&rows, 0, false, true));
        // Not while the turn runs, and not once plan mode is off.
        assert!(!awaiting_approval(&rows, 0, true, true));
        assert!(!awaiting_approval(&rows, 0, false, false));
        assert!(!awaiting_approval(&rows, 1, false, true));
        // Answered, or replaced by a newer plan.
        let answered = [plan.clone(), item("user", None, "Change step 2", None)];
        assert!(!awaiting_approval(&answered, 0, false, true));
        let revised = [plan.clone(), plan];
        assert!(!awaiting_approval(&revised, 0, false, true));
        assert!(awaiting_approval(&revised, 1, false, true));
    }

    #[test]
    fn the_thinking_preview_keeps_the_end_and_starts_on_a_line() {
        assert_eq!(thinking_tail("  short thought  ", 80), "short thought");
        let long = "first line that is long\nsecond line\nthird line";
        assert_eq!(thinking_tail(long, 26), "…\nsecond line\nthird line");
        // One long line is cut where it must be, on a character boundary.
        assert_eq!(thinking_tail("推理推理推理推理", 7), "…推理");
        assert_eq!(thinking_tail("", 10), "");
    }

    #[test]
    fn a_resize_question_names_its_picture_and_others_are_left_alone() {
        assert_eq!(
            image_resize(
                "IMAGE_RESIZE_CONFIRM:Resize large image for model input? The original file \
                 will not be changed: /work/figs/scan.png"
            ),
            Some("/work/figs/scan.png")
        );
        assert_eq!(image_resize("Run tool 'view_image'?"), None);
    }
}
