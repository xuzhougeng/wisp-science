//! Risk hints: after a turn ends, an independent Risk Advisor reads what the
//! user asked for and every step the turn took, and marks the steps that
//! deserve a second look. It only advises: it never blocks the turn, never
//! asks the agent to change the analysis, and its notes are attached to the
//! step they are about.

use crate::review::{transcript_blocks, truncate, BlockCaps};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wisp_llm::{Message, Role};

/// Risk Advisor system prompt: a fixed checklist, requirement fit first.
pub const RISK_ADVISOR_RUBRIC: &str = "\
You are a RISK ADVISOR for scientific data analysis. You are given one turn of \
another agent's working session: the user's request (`[step:0 USER]`) followed \
by every step the agent took — its replies and each tool call with the code or \
command it ran and the output (`[step:N TOOL:name]`). Point out the steps a \
careful researcher should look at again before relying on the result.

You advise; you do not judge, block, or ask for the work to be redone. A note \
says \"look here, because …\", attached to the one step it is about.

Go through this checklist in order:
1. Requirement fit. Does the code do what the user asked? A different test \
than requested (unpaired instead of paired), a sample the user excluded that \
is still in, the wrong group, column, threshold, or reference.
2. Said versus done. A number or conclusion in the agent's reply that no tool \
output in this turn supports, or that goes further than the output does.
3. Data integrity. Merges, joins, filters, or reshapes whose row or sample \
counts were not checked before and after; rows dropped silently; duplicated \
keys; missing values handled without saying so.
4. Statistics. No multiple-testing correction where many tests were run; a \
test that does not match the design (pairing, independence, distribution); a \
comparison whose direction (A versus B, sign of a fold change) is easy to \
read backwards.
5. Reproducibility. Reference, genome, or annotation versions that differ \
between steps; randomness without a fixed seed; hard-coded absolute paths; \
results that depend on an unrecorded manual step.

Rules:
- Every note must point at something visible in the step it cites: quote or \
name the line, argument, or output that raised it. Never add facts from your \
own knowledge about the data.
- Do not recompute anything and do not use tools.
- What you cannot see is not a risk: a check may have happened before this \
turn. Stay silent rather than guess.
- Do not restate what was done correctly, and do not pad. No notes is a good \
answer. At most 8 notes, most important first.
- Write `title`, `detail`, and `suggestion` in the language of the user's \
request.

Output one JSON object and nothing else:
{
  \"summary\": \"one sentence on what was looked at\",
  \"notes\": [
    {
      \"step\": 3,
      \"category\": \"requirement, claim, data, statistics, reproducibility, or other\",
      \"title\": \"what to be careful about, in a few words\",
      \"detail\": \"what in this step raises it\",
      \"suggestion\": \"what to check or confirm\",
      \"severity\": \"low, medium, or high\"
    }
  ]
}
Use the N from `[step:N ...]` as `step`. If nothing deserves a second look, \
return an empty notes array.";

/// `kind` of a risk report inside `session_reviews.report_json`, which also
/// holds Reviewer reports (they carry no `kind`).
pub const REPORT_KIND: &str = "risk";

/// A turn asked for by hand that the advisor cannot read any more.
pub const TURN_NOT_AVAILABLE: &str =
    "This turn is no longer in the conversation's working context, so it cannot be analyzed.";

const NOTE_LIMIT: usize = 8;
/// A note is a few sentences; a longer field was not one.
const FIELD_LIMIT: usize = 1_200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RiskNote {
    /// Row of the turn this note is about: 0 is the user's request, then one
    /// per transcript row, in the order `review::transcript_blocks` yields.
    #[serde(default)]
    pub step: usize,
    /// What that row is: `USER` (the request), `TOOL:<name>`, `ANSWER` (the
    /// turn's last reply), or `ASSISTANT` / `THINKING` for anything between.
    #[serde(default)]
    pub anchor: String,
    /// For a `TOOL:` row, its place among the turn's tool rows. Tool rows are
    /// the ones a window can find again reliably, so a mark goes by this and
    /// the tool name rather than by `step`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_index: Option<usize>,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub suggestion: String,
    #[serde(default)]
    pub severity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RiskReport {
    /// Always `REPORT_KIND`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    /// The turn's user message, in the transcript's user-turn index space.
    #[serde(default)]
    pub turn_index: usize,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub notes: Vec<RiskNote>,
    #[serde(default)]
    pub advisor_model: String,
    #[serde(default)]
    pub advisor_effort: String,
    /// `http_model` or `acp_agent`.
    #[serde(default)]
    pub advisor_backend: String,
}

/// Whether a persisted `session_reviews.report_json` is a risk report.
pub fn is_risk_report(report_json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(report_json)
        .ok()
        .and_then(|value| {
            value
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .map(|kind| kind == REPORT_KIND)
        })
        .unwrap_or(false)
}

/// The finished turn as the advisor sees it.
pub struct TurnWindow {
    pub turn_index: usize,
    /// Seq of the turn's last message: where the report is kept.
    pub message_seq: i64,
    pub messages: Vec<Message>,
}

/// One user turn, cut from a head-epoch message log. `turn_index` and
/// `start_seq` name that turn as the transcript does (its user-turn index and
/// the seq of its user message), so the steps the advisor counts are the rows
/// the transcript shows under that message; `next_seq` is the next turn's user
/// message, `None` for the latest turn. `None` when the request is not in the
/// log (a compaction moved it out): steps are counted from it.
pub fn turn_window(
    messages: Vec<(i64, Message)>,
    turn_index: usize,
    start_seq: i64,
    next_seq: Option<i64>,
) -> Option<TurnWindow> {
    let start = messages.iter().position(|(seq, _)| *seq == start_seq)?;
    if !crate::session_commands::is_user_bubble(&messages[start].1) {
        return None;
    }
    let end = next_seq
        .and_then(|next| messages.iter().position(|(seq, _)| *seq >= next))
        .unwrap_or(messages.len());
    let message_seq = messages[start..end].last()?.0;
    Some(TurnWindow {
        turn_index,
        message_seq,
        messages: messages
            .into_iter()
            .take(end)
            .skip(start)
            .map(|(_, message)| message)
            .collect(),
    })
}

/// A turn is worth advising on when it ran something and ended on an answer.
pub fn should_advise(turn: &[Message]) -> bool {
    // A turn parked on `ask_user` / `propose_plan` is waiting on the user. A
    // failed call lets the loop continue, so only the last assistant step
    // counts.
    let awaits_user = turn
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant)
        .is_some_and(|message| {
            message.tool_calls.iter().any(|call| {
                matches!(
                    call.function.name.as_str(),
                    wisp_tools::ask_user::ASK_USER | wisp_tools::plan::PROPOSE_PLAN
                )
            })
        });
    !awaits_user
        && turn.iter().any(|message| {
            message.role == Role::Tool
                && !matches!(
                    message.tool_name.as_deref(),
                    Some(
                        "attempt_completion"
                            | wisp_tools::ask_user::ASK_USER
                            | wisp_tools::plan::PROPOSE_PLAN
                    )
                )
        })
}

/// Whole-turn char budget. Code is what the advisor reads, so it is cut last.
const TOTAL_CAP: usize = 120_000;
const CAPS: [BlockCaps; 3] = [
    BlockCaps {
        input: 24_000,
        output: 4_000,
        thinking: 800,
    },
    BlockCaps {
        input: 8_000,
        output: 1_000,
        thinking: 300,
    },
    BlockCaps {
        input: 2_000,
        output: 300,
        thinking: 0,
    },
];

/// The turn as `[step:N LABEL]` blocks, and the label of every step. All
/// steps keep their number however much is cut, so a note's `step` always
/// names the same row.
pub fn serialize_turn(turn: &[Message]) -> (String, Vec<String>) {
    let mut blocks = Vec::new();
    for caps in &CAPS {
        // A capped block is never empty, so no row loses its step number.
        blocks = transcript_blocks(turn, caps);
        let size: usize = blocks.iter().map(|(_, body)| body.len() + 32).sum();
        if size <= TOTAL_CAP {
            break;
        }
    }
    let labels = blocks.iter().map(|(label, _)| label.clone()).collect();
    let text = blocks
        .iter()
        .enumerate()
        .map(|(step, (label, body))| format!("[step:{step} {label}]\n{body}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    (text, labels)
}

/// Parse the advisor's JSON, tolerating fences and surrounding prose. A note
/// that names no step of this turn, or says nothing, is dropped.
pub fn parse_report(raw: &str, labels: &[String], turn_index: usize) -> Result<RiskReport, String> {
    let value = crate::delegation_runtime::extract_json_candidates(raw)
        .into_iter()
        .rev()
        .find(|value| value.get("notes").is_some() || value.get("summary").is_some())
        .ok_or_else(|| "Risk Advisor returned no JSON report object.".to_string())?;
    let mut report: RiskReport =
        serde_json::from_value(value).map_err(|e| format!("Invalid Risk Advisor JSON: {e}"))?;
    report.kind = REPORT_KIND.into();
    report.id = Uuid::new_v4().to_string();
    report.turn_index = turn_index;
    report
        .notes
        .retain(|note| !note.title.trim().is_empty() && note.step < labels.len());
    report.notes.truncate(NOTE_LIMIT);
    let answer = labels.iter().rposition(|label| label == "ASSISTANT");
    for note in &mut report.notes {
        let label = &labels[note.step];
        note.tool_index = label.starts_with("TOOL:").then(|| {
            labels[..note.step]
                .iter()
                .filter(|label| label.starts_with("TOOL:"))
                .count()
        });
        note.anchor = if Some(note.step) == answer {
            "ANSWER".into()
        } else {
            label.clone()
        };
        note.category = match note.category.trim().to_ascii_lowercase().as_str() {
            "requirement" => "requirement",
            "claim" => "claim",
            "data" => "data",
            "statistics" => "statistics",
            "reproducibility" => "reproducibility",
            _ => "other",
        }
        .into();
        note.severity = match note.severity.trim().to_ascii_lowercase().as_str() {
            "high" => "high",
            "medium" | "med" => "medium",
            _ => "low",
        }
        .into();
        for field in [&mut note.title, &mut note.detail, &mut note.suggestion] {
            *field = truncate(field.trim(), FIELD_LIMIT);
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str, arguments: &str) -> Message {
        let mut message = Message::assistant("");
        message.tool_calls = vec![wisp_llm::ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: wisp_llm::FunctionCall {
                name: name.into(),
                arguments: arguments.into(),
            },
        }];
        message
    }

    fn analysis_turn() -> Vec<Message> {
        vec![
            Message::user("Run a paired t-test on before/after, excluding sample S7."),
            call("c1", "python", "scipy.stats.ttest_ind(before, after)"),
            Message::tool("c1", "python", "p=0.031"),
            Message::assistant("The paired test gives p = 0.031."),
        ]
    }

    #[test]
    fn steps_are_numbered_from_the_request_and_pair_code_with_output() {
        let (text, labels) = serialize_turn(&analysis_turn());
        assert_eq!(labels, ["USER", "TOOL:python", "ASSISTANT"]);
        assert!(
            text.starts_with("[step:0 USER]\nRun a paired t-test"),
            "{text}"
        );
        assert!(
            text.contains("[step:1 TOOL:python]\ninput:\nscipy.stats.ttest_ind(before, after)\noutput:\np=0.031"),
            "{text}"
        );
        assert!(text.contains("[step:2 ASSISTANT]"), "{text}");
    }

    #[test]
    fn a_long_turn_is_cut_without_renumbering_its_steps() {
        let mut turn = vec![Message::user("go")];
        for index in 0..40 {
            let id = format!("c{index}");
            let mut step = call(&id, "python", &"x = 1\n".repeat(2_000));
            step.reasoning = Some("thinking ".repeat(200));
            turn.push(step);
            turn.push(Message::tool(&id, "python", "y".repeat(9_000)));
        }
        turn.push(Message::assistant("done"));
        let (text, labels) = serialize_turn(&turn);
        assert_eq!(labels.len(), 1 + 40 * 2 + 1);
        assert!(text.len() <= TOTAL_CAP + 4_096, "{} chars", text.len());
        assert_eq!(labels[80], "TOOL:python");
        assert!(text.contains("[step:81 ASSISTANT]\ndone"));
    }

    #[test]
    fn notes_take_their_anchor_from_the_step_and_bad_ones_are_dropped() {
        let (_, labels) = serialize_turn(&analysis_turn());
        let raw = r#"Here is the report:
```json
{"summary":"Checked the test against the request.","notes":[
  {"step":1,"category":"Requirement","title":"Unpaired test","detail":"`ttest_ind` is the independent test; a paired one was asked for.","suggestion":"Confirm `ttest_rel` was intended.","severity":"HIGH"},
  {"step":1,"category":"sample","title":"S7 not excluded","detail":"No filter on S7.","suggestion":"Check.","severity":"med"},
  {"step":9,"category":"data","title":"No such step","detail":"x","suggestion":"y","severity":"low"},
  {"step":2,"category":"claim","title":"  ","detail":"x","suggestion":"y","severity":"low"},
  {"step":2,"category":"claim","title":"p-value wording","detail":"x","suggestion":"y","severity":"low"},
  {"step":0,"category":"requirement","title":"Ambiguous exclusion","detail":"x","suggestion":"y","severity":"low"}
]}
```"#;
        let report = parse_report(raw, &labels, 4).unwrap();
        assert_eq!(report.kind, REPORT_KIND);
        assert_eq!(report.turn_index, 4);
        assert!(!report.id.is_empty());
        assert_eq!(report.notes.len(), 4);
        assert_eq!(report.notes[2].anchor, "ANSWER");
        assert_eq!(report.notes[2].tool_index, None);
        assert_eq!(report.notes[3].anchor, "USER");
        assert_eq!(report.notes[0].anchor, "TOOL:python");
        assert_eq!(report.notes[0].tool_index, Some(0));
        assert_eq!(report.notes[0].category, "requirement");
        assert_eq!(report.notes[0].severity, "high");
        assert_eq!(report.notes[1].category, "other");
        assert_eq!(report.notes[1].severity, "medium");
        assert!(is_risk_report(&serde_json::to_string(&report).unwrap()));
    }

    #[test]
    fn no_notes_is_a_valid_report_and_prose_is_not() {
        let report =
            parse_report(r#"{"summary":"Nothing stood out.","notes":[]}"#, &[], 0).unwrap();
        assert!(report.notes.is_empty());
        assert!(parse_report("I found nothing.", &[], 0).is_err());
        assert!(!is_risk_report(
            r#"{"id":"r1","summary":"checked","findings":[]}"#
        ));
    }

    #[test]
    fn advice_is_for_turns_that_ran_something_and_answered() {
        assert!(should_advise(&analysis_turn()));
        assert!(!should_advise(&[
            Message::user("hi"),
            Message::assistant("x".repeat(900)),
        ]));
        assert!(!should_advise(&[
            Message::user("hi"),
            Message::tool("t1", "attempt_completion", "done"),
        ]));
        // Parked on a question: the analysis is not finished.
        let ask = call("q1", wisp_tools::ask_user::ASK_USER, "{}");
        assert!(!should_advise(&[
            Message::user("go"),
            Message::tool("t1", "python", "42"),
            ask,
            Message::tool("q1", wisp_tools::ask_user::ASK_USER, "{}"),
        ]));
    }

    #[test]
    fn the_window_is_the_named_turn_and_ends_on_its_last_message() {
        let mut log = vec![
            (3, Message::user("first question")),
            (4, Message::assistant("first answer")),
        ];
        log.extend(
            analysis_turn()
                .into_iter()
                .enumerate()
                .map(|(offset, message)| (10 + offset as i64, message)),
        );
        let window = turn_window(log.clone(), 1, 10, None).unwrap();
        assert_eq!(window.turn_index, 1);
        assert_eq!(window.message_seq, 13);
        assert_eq!(window.messages.len(), 4);
        assert!(window.messages[0]
            .content
            .as_text()
            .starts_with("Run a paired"));

        // An earlier turn stops before the next request.
        let earlier = turn_window(log.clone(), 0, 3, Some(10)).unwrap();
        assert_eq!(earlier.message_seq, 4);
        assert_eq!(earlier.messages.len(), 2);

        // The request left the head epoch, or the seq is not a request at
        // all: steps cannot be counted from it.
        assert!(turn_window(log.clone(), 1, 9, None).is_none());
        assert!(turn_window(log, 1, 11, None).is_none());
    }
}
