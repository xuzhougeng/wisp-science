use crate::acp::PlanDecision;
use crate::app_support::*;
use crate::bindings::{invoke, invoke_checked, schedule_run_output_follow};
use crate::dto::*;
use crate::i18n::{self, t, tf, use_locale, Locale};
use crate::research;
use crate::text::{event_target_value, format_duration_ms, md_to_html, tool_card_label};
use crate::window_capture_escape;
use leptos::*;
use serde_wasm_bindgen::to_value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Opens a Settings section from a failed-request error card (Models for a
/// rejected key or a stopped local gateway, Network for an unreachable host).
#[derive(Clone, Copy)]
pub(crate) struct OpenErrorSettings(pub Callback<String>);

#[derive(Clone, Copy)]
pub(crate) struct CompactionRowActions {
    pub undo: Callback<u64>,
    pub rewind_before: Callback<usize>,
}

/// The submission result is the durable link between a transcript row and a Run.
/// Never infer ownership from a command, title, or nearby timestamp.
pub(crate) fn submitted_run_id(name: &str, output: &str) -> Option<String> {
    if !matches!(
        name,
        "run_in_context" | "wisp_run_in_context" | "transfer_between_contexts"
    ) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    value
        .get("run_id")
        .or_else(|| value.get("id"))?
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
}

pub(crate) fn completed_run_owners(
    items: &[ChatItem],
    runs: &[RunSummary],
    frame_id: &str,
) -> HashMap<String, usize> {
    let mut owners = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        let ChatItem::Tool { name, output, .. } = item else {
            continue;
        };
        let Some(id) = submitted_run_id(name, output) else {
            continue;
        };
        let fallback = serde_json::from_str::<RunRecord>(output).ok();
        let run = runs
            .iter()
            .find(|run| run.id == id)
            .cloned()
            .or_else(|| fallback.as_ref().map(RunSummary::from));
        if run.is_some_and(|run| {
            run.frame_id.as_deref() == Some(frame_id)
                && matches!(
                    run.status.as_str(),
                    "succeeded" | "failed" | "cancelled" | "timed_out" | "lost"
                )
        }) {
            owners.entry(id).or_insert(index);
        }
    }
    owners
}

/// The run list's `output_fingerprint` for a record's output tails, computed
/// the way `run_summaries_in_scope` computes it in SQL: byte length, first 64
/// characters and last 128 characters of each tail.
fn run_output_fingerprint(record: &RunRecord) -> String {
    fn part(tail: Option<&str>) -> String {
        let tail = tail.unwrap_or_default();
        let head: String = tail.chars().take(64).collect();
        let count = tail.chars().count();
        let end: String = tail.chars().skip(count.saturating_sub(128)).collect();
        format!("{}:{head}:{end}", tail.len())
    }
    format!(
        "{}|{}",
        part(record.stdout_tail.as_deref()),
        part(record.stderr_tail.as_deref())
    )
}

/// Whether `record` is already the Run that the list row `summary` describes:
/// same lifecycle, progress, bookkeeping and output. A card holding such a
/// record has nothing to gain from reading the Run again. Any difference,
/// including output the list reports and the record lacks, says it does.
pub(crate) fn run_record_matches_summary(record: &RunRecord, summary: &RunSummary) -> bool {
    let mut expected = RunSummary::from(record);
    // Not carried by a record; it is the list's to report.
    expected.background_requested_at = summary.background_requested_at;
    expected.output_fingerprint = run_output_fingerprint(record);
    // The list bounds this text.
    expected.last_poll_error = expected
        .last_poll_error
        .map(|error| error.chars().take(2048).collect());
    expected == *summary
}

#[cfg(test)]
mod run_record_freshness_tests {
    use super::{run_output_fingerprint, run_record_matches_summary};
    use crate::dto::{RunRecord, RunSummary};

    fn record(status: &str, stdout: &str) -> RunRecord {
        serde_json::from_value(serde_json::json!({
            "id": "run-1", "frame_id": "session", "context_id": "local",
            "title": "Align reads", "kind": "command", "status": status,
            "command": "bwa mem", "created_at": 1, "started_at": 2,
            "ended_at": if status == "running" { serde_json::Value::Null } else { 9.into() },
            "exit_code": if status == "running" { serde_json::Value::Null } else { 0.into() },
            "stdout_tail": stdout, "stderr_tail": null, "remote_workdir": null,
            "timeout_secs": null, "last_polled_at": 5, "last_poll_error": null,
            "progress_json": "{}", "env_snapshot_json": "{}",
        }))
        .unwrap()
    }

    fn listed(record: &RunRecord) -> RunSummary {
        let mut summary = RunSummary::from(record);
        summary.output_fingerprint = run_output_fingerprint(record);
        summary
    }

    #[test]
    fn the_fingerprint_matches_the_list_query() {
        // length(CAST(x AS BLOB)) : substr(x,1,64) : substr(x,-128), per tail.
        let long = format!("{}中{}", "a".repeat(70), "z".repeat(130));
        let run = record("succeeded", &long);
        assert_eq!(
            run_output_fingerprint(&run),
            format!("{}:{}:{}|0::", long.len(), "a".repeat(64), "z".repeat(128))
        );
        assert_eq!(run_output_fingerprint(&record("running", "")), "0::|0::");
        // A tail shorter than either window is repeated whole.
        assert_eq!(
            run_output_fingerprint(&record("running", "done")),
            "4:done:done|0::"
        );
    }

    #[test]
    fn a_record_the_list_describes_needs_no_second_read() {
        let run = record("succeeded", "finished\n");
        let mut summary = listed(&run);
        assert!(run_record_matches_summary(&run, &summary));
        // Moving a Run to the background is the list's to report.
        summary.background_requested_at = Some(7);
        assert!(run_record_matches_summary(&run, &summary));
    }

    #[test]
    fn any_newer_fact_in_the_list_asks_for_the_record_again() {
        let submitted = record("running", "step 1\n");
        let changes: [fn(&mut RunSummary); 7] = [
            |summary: &mut RunSummary| summary.status = "succeeded".into(),
            |summary: &mut RunSummary| summary.ended_at = Some(9),
            |summary: &mut RunSummary| summary.exit_code = Some(0),
            |summary: &mut RunSummary| summary.progress_json = r#"{"done":3}"#.into(),
            |summary: &mut RunSummary| summary.harvested_at = Some(11),
            |summary: &mut RunSummary| summary.last_poll_error = Some("ssh: timed out".into()),
            |summary: &mut RunSummary| {
                summary.output_fingerprint = "14:step 1\nstep 2\n:step 1\nstep 2\n|0::".into()
            },
        ];
        for change in changes {
            let mut summary = listed(&submitted);
            change(&mut summary);
            assert!(!run_record_matches_summary(&submitted, &summary));
        }
        // A list row built from the record itself carries no output
        // fingerprint, so it never vouches for the record.
        assert!(!run_record_matches_summary(
            &submitted,
            &RunSummary::from(&submitted)
        ));
    }
}

#[cfg(test)]
mod submitted_run_id_tests {
    use super::{completed_run_owners, submitted_run_id};
    use crate::app_support::completed_activity_groups;
    use crate::dto::{ChatItem, RunSummary};

    fn tool(name: &str, output: &str) -> ChatItem {
        ChatItem::Tool {
            name: name.into(),
            ok: Some(true),
            input: "ssh:CPU3:/data/file.png".into(),
            output: output.into(),
            started_at_ms: None,
            duration_ms: Some(46),
        }
    }

    fn run(id: &str, frame_id: &str, status: &str) -> RunSummary {
        RunSummary {
            id: id.into(),
            frame_id: Some(frame_id.into()),
            context_id: "ssh:CPU3".into(),
            title: "Download file.png from CPU3".into(),
            kind: "file_transfer".into(),
            status: status.into(),
            created_at: 1,
            started_at: Some(1),
            ended_at: Some(2),
            exit_code: Some(0),
            remote_workdir: None,
            timeout_secs: None,
            last_polled_at: None,
            last_poll_error: None,
            progress_json: "{}".into(),
            harvested_at: None,
            cleaned_at: None,
            cleanup_error: None,
            background_requested_at: None,
            output_fingerprint: String::new(),
        }
    }

    #[test]
    fn extracts_ids_from_compute_and_transfer_submissions() {
        let output = r#"{"run_id":"xfer-1","status":"submitted"}"#;
        assert_eq!(
            submitted_run_id("run_in_context", r#"{"run_id":"run-1"}"#).as_deref(),
            Some("run-1")
        );
        assert_eq!(
            submitted_run_id("wisp_run_in_context", r#"{"id":"run-2"}"#).as_deref(),
            Some("run-2")
        );
        assert_eq!(
            submitted_run_id("transfer_between_contexts", output).as_deref(),
            Some("xfer-1")
        );
        assert_eq!(submitted_run_id("monitor_run", output), None);
        assert_eq!(submitted_run_id("harvest_run", output), None);
        assert_eq!(submitted_run_id("shell", output), None);
    }

    #[test]
    fn completed_monitors_and_their_commentary_share_the_submission_activity() {
        let monitor = |name: &str, id: &str| ChatItem::Tool {
            name: name.into(),
            input: format!(" {id} "),
            output: "monitored output".into(),
            ok: Some(true),
            started_at_ms: None,
            duration_ms: Some(50),
        };
        let assistant = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let mut items = vec![
            ChatItem::User("Analyze and transfer".into()),
            tool(
                "run_in_context",
                r#"{"run_id":"run-1","status":"submitted"}"#,
            ),
            monitor("monitor_run", "run-1"),
            tool(
                "transfer_between_contexts",
                r#"{"run_id":"xfer-1","status":"submitted"}"#,
            ),
            assistant("Checking the transfer"),
            ChatItem::Reasoning("Verify the result".into()),
            monitor("wisp_monitor_run", "xfer-1"),
            assistant("Final report"),
        ];
        for status in ["succeeded", "failed", "cancelled", "timed_out", "lost"] {
            let owners = completed_run_owners(
                &items,
                &[
                    run("run-1", "session", status),
                    run("xfer-1", "session", status),
                ],
                "session",
            );
            assert_eq!(
                completed_activity_groups(&items, false, &owners),
                vec![1..7]
            );
            assert!(completed_activity_groups(&items, true, &owners).is_empty());
        }

        // Running, unknown, and foreign Runs must keep their standalone card.
        for first in [
            run("run-1", "session", "running"),
            run("run-1", "elsewhere", "succeeded"),
            run("unrelated", "session", "succeeded"),
        ] {
            let owners = completed_run_owners(
                &items,
                &[first, run("xfer-1", "session", "succeeded")],
                "session",
            );
            assert_eq!(
                completed_activity_groups(&items, false, &owners),
                vec![1..2, 3..7]
            );
        }

        let owners = completed_run_owners(
            &items,
            &[
                run("run-1", "session", "succeeded"),
                run("xfer-1", "session", "succeeded"),
            ],
            "session",
        );
        items.push(ChatItem::QueuedUser {
            id: 1,
            text: "Queued question".into(),
        });
        assert!(completed_activity_groups(&items, true, &owners).is_empty());
        items.pop();
        items.push(ChatItem::User("Next question".into()));
        assert_eq!(completed_activity_groups(&items, true, &owners), vec![1..7]);
    }

    #[test]
    fn completed_transfers_are_owned_by_their_submission_row() {
        let items = vec![
            ChatItem::User("download results".into()),
            tool(
                "transfer_between_contexts",
                r#"{"run_id":"xfer-1","status":"submitted"}"#,
            ),
            tool("shell", r#"{"run_id":"xfer-1"}"#),
        ];
        let owners = completed_run_owners(
            &items,
            &[run("xfer-1", "live-session", "succeeded")],
            "live-session",
        );
        assert_eq!(owners.get("xfer-1"), Some(&1));
    }

    #[test]
    fn running_transfers_stay_unowned_until_they_settle() {
        let items = vec![tool(
            "transfer_between_contexts",
            r#"{"run_id":"xfer-1","status":"submitted"}"#,
        )];
        let owners = completed_run_owners(
            &items,
            &[run("xfer-1", "live-session", "running")],
            "live-session",
        );
        assert!(owners.is_empty());
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CompletedRunCards {
    pub owners: Memo<HashMap<String, usize>>,
    pub runs: RwSignal<Vec<RunSummary>>,
    pub clock: ReadSignal<i64>,
    pub dismissed: RwSignal<HashSet<String>>,
}

/// Risk notes of the conversation on screen, by the transcript row each is
/// about (`risk_marks_for`). Empty in the model-context view, whose rows are
/// not the transcript's.
#[derive(Clone, Copy)]
pub(crate) struct RiskMarks(pub(crate) Memo<HashMap<usize, Vec<RiskNote>>>);

/// Root-owned "show me that step" for one note of a risk report
/// (`(turn index, note)`): opens the step's group and scrolls to it.
#[derive(Clone, Copy)]
pub(crate) struct RiskJump(pub(crate) Callback<(usize, RiskNote)>);

/// Root-owned risk analysis on request: `run` takes `(session id, turn
/// index)`, the latest turn when the index is absent; `running` holds the
/// sessions an analysis is under way for.
#[derive(Clone, Copy)]
pub(crate) struct RiskRun {
    pub(crate) run: Callback<(String, Option<usize>)>,
    pub(crate) running: RwSignal<HashSet<String>>,
}

fn risk_category_key(category: &str) -> &'static str {
    match category {
        "requirement" => "risk.category.requirement",
        "claim" => "risk.category.claim",
        "data" => "risk.category.data",
        "statistics" => "risk.category.statistics",
        "reproducibility" => "risk.category.reproducibility",
        _ => "risk.category.other",
    }
}

/// One note as it is drawn on the row it is about: what to be careful of,
/// then why and what to check behind a disclosure.
fn render_risk_mark(note: RiskNote, locale: ReadSignal<Locale>) -> View {
    let category = risk_category_key(&note.category);
    let has_body = !note.detail.is_empty() || !note.suggestion.is_empty();
    let head = view! {
        <span class="risk-mark-icon" aria-hidden="true">{compose_icon("triangle-alert")}</span>
        <span class="risk-pill">{move || t(locale.get(), category)}</span>
        <span class="risk-mark-title">{note.title}</span>
    };
    if !has_body {
        return view! {
            <div class="risk-mark" data-testid="risk-mark" data-severity=note.severity>
                <div class="risk-mark-head">{head}</div>
            </div>
        }
        .into_view();
    }
    view! {
        <details class="risk-mark" data-testid="risk-mark" data-severity=note.severity>
            <summary class="risk-mark-head">{head}</summary>
            <div class="risk-mark-body">
                {(!note.detail.is_empty()).then(|| view! { <p>{note.detail}</p> })}
                {(!note.suggestion.is_empty()).then(|| view! {
                    <p class="risk-mark-suggestion">
                        <strong>{move || t(locale.get(), "risk.suggestion")}</strong>
                        {note.suggestion}
                    </p>
                })}
            </div>
        </details>
    }
    .into_view()
}

/// The risk notes on transcript row `index`, if any. Notes arrive after the
/// turn ended, so the row reads them reactively instead of being rebuilt.
pub(crate) fn risk_marks_slot(index: usize) -> impl IntoView {
    let locale = use_locale();
    let marks = use_context::<RiskMarks>();
    move || {
        marks
            .and_then(|marks| marks.0.with(|rows| rows.get(&index).cloned()))
            .map(|notes| {
                view! {
                    <div class="risk-marks" role="note"
                        aria-label=move || t(locale.get(), "risk.title")>
                        {notes
                            .into_iter()
                            .map(|note| render_risk_mark(note, locale))
                            .collect_view()}
                    </div>
                }
            })
    }
}

/// The Risk Advisor's report under its turn: every note, each with a way to
/// the step it is about. The steps of a finished turn are folded away, so
/// this is where the notes are first seen.
fn render_risk_report(report: RiskReport, locale: ReadSignal<Locale>) -> View {
    let jump = use_context::<RiskJump>();
    let count_text = report.notes.len().to_string();
    let model = match (report.advisor_model.trim(), report.advisor_effort.trim()) {
        ("", "") => String::new(),
        (model, "") => model.to_string(),
        ("", effort) => effort.to_string(),
        (model, effort) => format!("{model} · {effort}"),
    };
    let copy = format!(
        "{}\n\n{}",
        report.summary,
        report
            .notes
            .iter()
            .map(|note| format!("- {}\n  {}\n  {}", note.title, note.detail, note.suggestion))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let turn_index = report.turn_index;
    let notes = report
        .notes
        .into_iter()
        .map(|note| {
            let category = risk_category_key(&note.category);
            let target = note.clone();
            view! {
                <li class="risk-note" data-severity=note.severity>
                    <div class="risk-note-head">
                        <span class="risk-pill">{move || t(locale.get(), category)}</span>
                        <span class="risk-note-title">{note.title}</span>
                        {jump.map(|jump| view! {
                            <button type="button" class="tool-btn risk-jump"
                                on:click=move |_| jump.0.call((turn_index, target.clone()))>
                                {move || t(locale.get(), "risk.go_to_step")}
                            </button>
                        })}
                    </div>
                    {(!note.detail.is_empty()).then(|| view! { <p class="risk-note-detail">{note.detail}</p> })}
                    {(!note.suggestion.is_empty()).then(|| view! {
                        <p class="risk-note-detail risk-mark-suggestion">
                            <strong>{move || t(locale.get(), "risk.suggestion")}</strong>
                            {note.suggestion}
                        </p>
                    })}
                </li>
            }
        })
        .collect_view();
    view! {
        <div class="risk-card" data-testid="risk-hints">
            <div class="risk-head">
                <span class="risk-badge" aria-hidden="true">{compose_icon("triangle-alert")}</span>
                <span>{move || t(locale.get(), "risk.title")}</span>
                <span class="risk-count">{move || tf(locale.get(), "risk.notes_n", &[("n", &count_text)])}</span>
                {(!model.is_empty()).then(|| view! { <span class="risk-model">{model}</span> })}
                <button type="button" class="tool-btn card-copy"
                    title=move || t(locale.get(), "ctx.copy_message")
                    on:click=move |_| copy_text(copy.clone())>
                    {move || t(locale.get(), "msg.copy")}
                </button>
            </div>
            {(!report.summary.is_empty()).then(|| view! { <div class="risk-summary">{report.summary}</div> })}
            <ul class="risk-notes">{notes}</ul>
            <div class="risk-foot">{move || t(locale.get(), "risk.advice_only")}</div>
        </div>
    }
    .into_view()
}

/// Root-owned entry into the side chat for one Run (`(run id, title)`), shared
/// through the Leptos context so a run card anywhere can ask about itself.
#[derive(Clone, Copy)]
pub(crate) struct SideChatRun(pub(crate) Callback<(String, String)>);

/// True for items whose `render_item` produces an empty view, so the thread
/// loop can drop their wrapper `<div>` and avoid a dangling `.thread` gap (#19).
pub(crate) fn renders_nothing(item: &ChatItem) -> bool {
    if item.is_context_tombstone() {
        return false;
    }
    matches!(item, ChatItem::Assistant { text, .. } if text.trim().is_empty())
        || matches!(item, ChatItem::Tool { name, .. } if name == "attempt_completion")
        || matches!(item, ChatItem::FileChanged(_))
        || matches!(item, ChatItem::QueuedUser { .. })
        || matches!(item, ChatItem::AppContextNotice(_))
}

/// True while the running turn has put nothing on screen yet: every row
/// after its user message is one `renders_nothing` skips, the empty optimistic
/// reply included. The thread then shows a waiting row, so the stretch before
/// the first token, reasoning, or tool call is not a blank gap that reads as a
/// stalled turn (#1720). Queued turns sit after the active one and are ignored.
pub(crate) fn turn_awaits_first_output(items: &[ChatItem]) -> bool {
    let active = &items[..trailing_queue_start(items)];
    let turn_start = active
        .iter()
        .rposition(|item| matches!(item, ChatItem::User(_)))
        .map_or(0, |index| index + 1);
    active[turn_start..].iter().all(renders_nothing)
}

pub(crate) fn class_for(item: &ChatItem) -> &'static str {
    match item {
        ChatItem::User(_) => "msg user",
        ChatItem::QueuedUser { .. } => "msg user queued",
        ChatItem::Assistant { text, .. } if text.starts_with("Error: ") => "tool-wrap",
        item if item.is_context_tombstone() => "msg context-tombstone-row",
        ChatItem::Assistant { .. } => "msg assistant",
        ChatItem::BranchMerge { .. } => "branch-merge-card-row",
        ChatItem::Reasoning(_) => "msg reasoning",
        ChatItem::Tool { name, .. } if is_run_monitor_tool(name) => "tool-wrap run-monitor-wrap",
        ChatItem::Tool { name, .. } if is_image_generation_tool(name) => {
            "tool-wrap image-generation-wrap"
        }
        ChatItem::Tool { name, .. } if is_video_generation_tool(name) => {
            "tool-wrap video-generation-wrap"
        }
        ChatItem::Tool { .. } => "tool-wrap",
        ChatItem::FileChanged(_) => "artifact-write-marker",
        ChatItem::ApprovalPending { .. } => "tool-wrap approval-wrap-row",
        ChatItem::AcpPermission { .. } => "tool-wrap approval-wrap-row",
        ChatItem::AcpTool { .. } => "tool-wrap",
        ChatItem::Usage { .. } => "usage-row",
        ChatItem::Compaction { .. } => "context-compaction-row",
        ChatItem::ReviewTransition { .. } => "review-transition-row",
        ChatItem::Review(_) => "tool-wrap",
        ChatItem::RiskHints(_) => "tool-wrap",
        ChatItem::Plan(_) => "tool-wrap plan-wrap",
        ChatItem::Question(_) => "tool-wrap plan-question-wrap",
        ChatItem::AppContextNotice(_) => "app-context-notice-row",
        ChatItem::System(_) => "msg system context-system-row",
        ChatItem::Checkpoint(_) => "msg checkpoint context-checkpoint-row",
    }
}

fn render_context_tombstone(item: &ChatItem, locale: ReadSignal<Locale>) -> View {
    let (name, body) = match item {
        ChatItem::Tool { name, output, .. } => (name.clone(), output.clone()),
        ChatItem::Assistant { text, .. } => (String::new(), text.clone()),
        _ => return view! {}.into_view(),
    };
    let archive = context_tombstone_archive_ref(&body)
        .unwrap_or("")
        .to_string();
    let named = !name.is_empty() && name != "attempt_completion";
    view! {
        <details class="context-tombstone-row" data-testid="context-tombstone-row">
            <summary>
                {compose_icon("archive")}
                <span class="context-tombstone-name">{move || {
                    let loc = locale.get();
                    if named {
                        tf(loc, "chat.context_tombstone_named", &[("name", &name)])
                    } else {
                        t(loc, "chat.context_tombstone").to_string()
                    }
                }}</span>
                {(!archive.is_empty()).then(|| view! {
                    <code class="context-tombstone-ref">{archive.clone()}</code>
                })}
            </summary>
            <pre class="context-tombstone-body">{body}</pre>
        </details>
    }
    .into_view()
}

/// "482" below 1k, "12.3k" above — same scale the status bar uses.
pub(crate) fn fmt_tokens(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{:.1}k", n as f64 / 1000.0)
    }
}

pub(crate) fn context_percent(used: usize, max: usize) -> usize {
    if max == 0 {
        0
    } else {
        ((((used as u128) * 100 + (max as u128 / 2)) / max as u128) as usize).min(100)
    }
}

/// Default bands from #931: under 70% is idle, 70–90% is a warning, above
/// 90% is danger. A missing window must not look like 0%.
pub(crate) const CONTEXT_USAGE_WARN_PCT: usize = 70;
pub(crate) const CONTEXT_USAGE_DANGER_PCT: usize = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextUsageTone {
    Unknown,
    Ok,
    Warn,
    Danger,
}

impl ContextUsageTone {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Danger => "danger",
        }
    }
}

pub(crate) fn context_usage_tone(used: usize, max: usize) -> ContextUsageTone {
    if max == 0 {
        return ContextUsageTone::Unknown;
    }
    let pct = context_percent(used, max);
    if pct > CONTEXT_USAGE_DANGER_PCT {
        ContextUsageTone::Danger
    } else if pct >= CONTEXT_USAGE_WARN_PCT {
        ContextUsageTone::Warn
    } else {
        ContextUsageTone::Ok
    }
}

pub(crate) fn context_usage_percent_label(used: usize, max: usize) -> String {
    if max == 0 {
        "—".into()
    } else {
        format!("{}%", context_percent(used, max))
    }
}

pub(crate) fn context_usage_tooltip(snapshot: &ContextUsageSnapshot, locale: Locale) -> String {
    if snapshot.max == 0 {
        return t(locale, "context_usage.tooltip_unknown").into();
    }
    let used = fmt_context_tokens(snapshot.used);
    let max = fmt_context_limit(snapshot.max);
    tf(
        locale,
        if snapshot.estimated {
            "context_usage.tooltip_estimated"
        } else {
            "context_usage.tooltip_exact"
        },
        &[("used", &used), ("max", &max)],
    )
}

pub(crate) fn fmt_context_tokens(tokens: usize) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 1_000_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    }
}

pub(crate) fn fmt_context_limit(tokens: usize) -> String {
    if tokens >= 1_000_000 && tokens % 1_000_000 == 0 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 && tokens % 1_000 == 0 {
        format!("{}K", tokens / 1_000)
    } else {
        fmt_context_tokens(tokens)
    }
}

#[derive(Clone)]
pub(crate) struct ContextUsageRow {
    pub(crate) label: String,
    pub(crate) tokens: usize,
    pub(crate) color: &'static str,
}

pub(crate) fn context_usage_rows(
    snapshot: &ContextUsageSnapshot,
    locale: Locale,
) -> Vec<ContextUsageRow> {
    let Some(usage) = snapshot.breakdown else {
        // ACP only reports used/max; do not invent native category splits.
        return vec![ContextUsageRow {
            label: t(locale, "context_usage.remote_context").into(),
            tokens: snapshot.used,
            color: "conversation",
        }];
    };
    [
        ("context_usage.system_prompt", usage.system_prompt, "system"),
        (
            "context_usage.tool_definitions",
            usage.tool_definitions,
            "tools",
        ),
        ("context_usage.rules", usage.rules, "rules"),
        ("context_usage.skills", usage.skills, "skills"),
        (
            "context_usage.mcp_dynamic_tools",
            usage.mcp_dynamic_tools,
            "dynamic",
        ),
        (
            "context_usage.subagent_definitions",
            usage.subagent_definitions,
            "subagents",
        ),
        (
            "context_usage.conversation",
            usage.conversation,
            "conversation",
        ),
    ]
    .into_iter()
    .map(|(key, tokens, color)| ContextUsageRow {
        label: t(locale, key).into(),
        tokens,
        color,
    })
    .collect()
}

pub(crate) fn context_usage_detail_text(details: &ContextUsageDetails, color: &str) -> String {
    let tools = |items: &[ContextToolDetail]| {
        items
            .iter()
            .map(|item| format!("{}\n{}", item.name, item.description))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    match color {
        "system" => details.system_prompt.clone(),
        "tools" => tools(&details.tool_definitions),
        "rules" => details.rules.clone(),
        "skills" => details.skills.clone(),
        "dynamic" => tools(&details.mcp_dynamic_tools),
        "subagents" => tools(&details.subagent_definitions),
        _ => String::new(),
    }
}

#[cfg(test)]
mod token_format_tests {
    use super::{
        context_percent, context_usage_percent_label, context_usage_rows, context_usage_tone,
        context_usage_tooltip, fmt_context_limit, fmt_context_tokens, fmt_tokens, renders_nothing,
        turn_awaits_first_output, ContextUsageTone,
    };
    use crate::dto::{ContextUsage, ContextUsageSnapshot};
    use crate::i18n::Locale;

    #[test]
    fn small_counts_are_not_rounded_to_zero() {
        assert_eq!(fmt_tokens(81), "81");
        assert_eq!(fmt_tokens(136_286), "136.3k");
    }

    #[test]
    fn a_running_turn_awaits_output_until_its_first_visible_row() {
        use crate::dto::ChatItem;
        let reply = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let earlier = [ChatItem::User("first".into()), reply("answered")];
        // Just sent: the user bubble and the empty optimistic reply.
        let mut items = earlier.to_vec();
        items.extend([ChatItem::User("second".into()), reply("")]);
        assert!(turn_awaits_first_output(&items));
        // A turn queued behind the running one does not count as its output.
        items.push(ChatItem::QueuedUser {
            id: 1,
            text: "later".into(),
        });
        assert!(turn_awaits_first_output(&items));
        // Reasoning, a tool call, or reply text each end the wait.
        let mut thinking = items.clone();
        thinking.insert(3, ChatItem::Reasoning("hmm".into()));
        assert!(!turn_awaits_first_output(&thinking));
        let mut calling = items.clone();
        calling.insert(
            3,
            ChatItem::Tool {
                name: "shell".into(),
                ok: None,
                input: "ls".into(),
                output: String::new(),
                started_at_ms: None,
                duration_ms: None,
            },
        );
        assert!(!turn_awaits_first_output(&calling));
        items[3] = reply("streaming");
        assert!(!turn_awaits_first_output(&items));
        // An earlier, answered turn is not waiting.
        assert!(!turn_awaits_first_output(&earlier));
    }

    #[test]
    fn queued_turns_do_not_occupy_a_transcript_row() {
        use crate::dto::{AppContextNotice, ChatItem};
        assert!(renders_nothing(&ChatItem::QueuedUser {
            id: 1,
            text: "later".into(),
        }));
        assert!(!renders_nothing(&ChatItem::User("sent".into())));
        assert!(renders_nothing(&ChatItem::AppContextNotice(
            AppContextNotice {
                context_id: "app".into(),
                app_name: "plot".into(),
                state: "ready".into(),
                summary: String::new(),
                structured_preview: None,
            }
        )));
        let tombstone = "[compacted; full content archived at wisp-history:abc — retrieve only narrow ranges with read/grep; do not load the whole archive back into context]";
        assert!(renders_nothing(&ChatItem::Tool {
            name: "attempt_completion".into(),
            ok: Some(true),
            input: String::new(),
            output: "final report".into(),
            started_at_ms: None,
            duration_ms: None,
        }));
        assert!(!renders_nothing(&ChatItem::Tool {
            name: "attempt_completion".into(),
            ok: Some(true),
            input: String::new(),
            output: tombstone.into(),
            started_at_ms: None,
            duration_ms: None,
        }));
    }

    #[test]
    fn context_counts_match_the_usage_panel_format() {
        assert_eq!(context_percent(79_900, 300_000), 27);
        assert_eq!(fmt_context_tokens(6_000), "6.0K");
        assert_eq!(fmt_context_tokens(79_900), "79.9K");
        assert_eq!(fmt_context_limit(300_000), "300K");
    }

    #[test]
    fn context_usage_tone_uses_warn_and_danger_bands() {
        assert_eq!(context_usage_tone(0, 0), ContextUsageTone::Unknown);
        assert_eq!(context_usage_tone(69, 100), ContextUsageTone::Ok);
        assert_eq!(context_usage_tone(70, 100), ContextUsageTone::Warn);
        assert_eq!(context_usage_tone(90, 100), ContextUsageTone::Warn);
        assert_eq!(context_usage_tone(91, 100), ContextUsageTone::Danger);
        assert_eq!(context_usage_percent_label(0, 0), "—");
        assert_eq!(context_usage_percent_label(79_900, 128_000), "62%");
        let tooltip = context_usage_tooltip(
            &ContextUsageSnapshot {
                used: 79_900,
                max: 128_000,
                breakdown: None,
                estimated: true,
            },
            Locale::En,
        );
        assert!(tooltip.contains("79.9K"));
        assert!(tooltip.contains("128K"));
        assert_eq!(
            context_usage_tooltip(
                &ContextUsageSnapshot {
                    used: 1_200,
                    max: 0,
                    breakdown: None,
                    estimated: false,
                },
                Locale::En,
            ),
            "Context window unknown for this model"
        );
    }

    #[test]
    fn acp_totals_keep_a_single_remote_row() {
        let rows = context_usage_rows(
            &ContextUsageSnapshot {
                used: 1_200,
                max: 8_000,
                breakdown: None,
                estimated: false,
            },
            Locale::En,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "Agent-reported total");
        assert_eq!(rows[0].tokens, 1_200);
    }

    #[test]
    fn categorized_native_usage_keeps_seven_rows() {
        let rows = context_usage_rows(
            &ContextUsageSnapshot {
                used: 79_900,
                max: 300_000,
                breakdown: Some(ContextUsage {
                    system_prompt: 6_000,
                    tool_definitions: 22_700,
                    rules: 2_200,
                    skills: 6_100,
                    mcp_dynamic_tools: 4_200,
                    subagent_definitions: 2_400,
                    conversation: 36_300,
                }),
                estimated: true,
            },
            Locale::En,
        );
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[6].label, "Conversation");
        assert_eq!(rows[6].tokens, 36_300);
    }
}

/// One thread render unit: either a single message, or a coalesced steps panel.
///
/// Rows store message indices, not cloned messages: the keyed `<For>` rebuilds
/// a row only when its fingerprint key changes, so cloning the message lazily
/// inside `children` (via `items.with_untracked`) turns per-flush deep clones
/// of the whole render window into one clone per actually-changed row.
#[derive(Clone)]
pub(crate) enum ThreadRow {
    AutoRun {
        run_id: String,
    },
    Item {
        i: usize,
        timestamp: Option<i64>,
        commentary: bool,
        compact_assistant: bool,
        streaming_assistant: bool,
        streaming_reasoning: bool,
    },
    Steps {
        indices: Vec<usize>,
        live: bool,
        ui_indices: String,
    },
    Activity {
        indices: Vec<usize>,
        ui_indices: String,
        duration_ms: Option<u64>,
    },
}

const STREAMING_REASONING_MAX_BYTES: usize = 64 * 1024;

/// Summary row of a reasoning disclosure: icon, label, and a chevron that
/// turns when the body opens. "Thinking…" only while the text still streams.
fn reasoning_summary(locale: Locale, streaming: bool) -> impl IntoView {
    let label = if streaming {
        "chat.reasoning_live"
    } else {
        "chat.reasoning_done"
    };
    view! {
        <span class="rz-icon">{compose_icon("brain")}</span>
        <span class="rz-label">{t(locale, label)}</span>
        <span class="rz-chevron">{compose_icon("chevron-right")}</span>
    }
}

fn streaming_reasoning_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…\n{}", &text[start..])
}

/// Keep the live reasoning row mounted while its source string grows. Closed
/// details do not subscribe to or materialize the body; an opened live view is
/// bounded so repeated signal flushes cannot copy an ever-growing string.
#[component]
pub(crate) fn StreamingReasoningMessage(
    items: Signal<Vec<ChatItem>>,
    source_item: usize,
    session_id: String,
    disclosure_state: RwSignal<HashMap<String, bool>>,
) -> impl IntoView {
    let locale = use_locale();
    let open_id = format!("{session_id}:reasoning:{source_item}");
    let toggle_id = open_id.clone();
    let open_key = open_id.clone();
    let open = create_memo(move |_| disclosure_open(disclosure_state, &open_key, false));
    // Only the transcript tail is still streaming; once a tool call or answer
    // follows, the row stays mounted for the turn but reads as settled.
    let streaming = create_memo(move |_| {
        items.with(|rows| {
            rows.get(source_item + 1..).is_none_or(|rest| {
                rest.iter()
                    .all(|item| matches!(item, ChatItem::QueuedUser { .. }))
            })
        })
    });
    view! {
        <details class="rz" class:live=move || streaming.get() open=move || open.get()>
            <summary on:click=move |event| {
                event.prevent_default();
                toggle_disclosure(disclosure_state, &toggle_id, false);
            }>{move || reasoning_summary(locale.get(), streaming.get())}</summary>
            {move || open.get().then(|| {
                let text = items.with(|rows| match rows.get(source_item) {
                    Some(ChatItem::Reasoning(text)) => {
                        streaming_reasoning_text(text, STREAMING_REASONING_MAX_BYTES)
                    }
                    _ => String::new(),
                });
                view! { <div class="body">{text}</div> }
            })}
        </details>
    }
}

#[cfg(test)]
mod streaming_reasoning_tests {
    use super::streaming_reasoning_text;

    #[test]
    fn keeps_short_text_and_bounds_utf8_tail() {
        assert_eq!(streaming_reasoning_text("短文", 16), "短文");
        let preview = streaming_reasoning_text("甲乙丙丁", 7);
        assert_eq!(preview, "…\n丙丁");
    }
}

/// Compact, foldable summary of consecutive tool calls. Collapsed by default;
/// auto-opens while it is the live tail so progress stays visible.
///
/// Built as a manual accordion (signal + `class:open`) rather than
/// `<details>/<summary>`: the UA disclosure marker survives `list-style:none`
/// + `::-webkit-details-marker` here (WebKit and Blink alike), and there is no
/// portable way to drop it — so we don't render one.
pub(crate) fn disclosure_open(
    states: RwSignal<HashMap<String, bool>>,
    id: &str,
    automatic: bool,
) -> bool {
    states.with(|values| values.get(id).copied().unwrap_or(automatic))
}

pub(crate) fn toggle_disclosure(
    states: RwSignal<HashMap<String, bool>>,
    id: &str,
    automatic: bool,
) {
    states.update(|values| {
        let current = values.get(id).copied().unwrap_or(automatic);
        values.insert(id.to_string(), !current);
    });
}

pub(crate) fn nested_links_toggle(
    locale: Locale,
    label_key: &'static str,
    expand_key: &'static str,
    collapse_key: &'static str,
    count: usize,
    open_id: String,
    states: RwSignal<HashMap<String, bool>>,
    test_id: &'static str,
) -> impl IntoView {
    let id_expanded = open_id.clone();
    let id_class = open_id.clone();
    let id_click = open_id.clone();
    let id_title = open_id.clone();
    let id_label = open_id;
    let count_label = count.to_string();
    view! {
        <button type="button" class="message-nest-toggle"
            data-testid=test_id
            aria-expanded=move || disclosure_open(states, &id_expanded, true).to_string()
            title=move || t(
                locale,
                if disclosure_open(states, &id_title, true) { collapse_key } else { expand_key },
            )
            aria-label=move || {
                let action = t(
                    locale,
                    if disclosure_open(states, &id_label, true) { collapse_key } else { expand_key },
                );
                format!("{action} ({count})")
            }
            on:click=move |_| toggle_disclosure(states, &id_click, true)>
            <span class="message-nest-caret" class:collapsed=move || !disclosure_open(states, &id_class, true) aria-hidden="true">
                {compose_icon("chevron-down")}
            </span>
            <span class="message-nest-label">{t(locale, label_key)}</span>
            <span class="message-nest-count">{count_label}</span>
        </button>
    }
}

/// Collapsed-header label for a step group. `elapsed` is the pre-formatted run
/// duration, and is only ever `Some` for a settled step-count header — the
/// running and activity-done headers show it in the meta slot instead.
pub(crate) fn steps_title(
    locale: Locale,
    completed_turn: bool,
    live: bool,
    model_wait_message: Option<&str>,
    n_tools: usize,
    elapsed: Option<&str>,
) -> String {
    match (completed_turn, live, model_wait_message, n_tools, elapsed) {
        (true, _, _, _, _) => t(locale, "chat.activity_done").to_string(),
        (_, true, Some(_), _, _) => t(locale, "chat.model_waiting").to_string(),
        (_, true, None, _, _) => t(locale, "chat.steps_running").to_string(),
        (_, _, _, 1, None) => t(locale, "chat.steps_1").to_string(),
        (_, _, _, 1, Some(d)) => tf(locale, "chat.steps_1_time", &[("t", d)]),
        (_, _, _, n, None) => tf(locale, "chat.steps_n", &[("n", &n.to_string())]),
        (_, _, _, n, Some(d)) => tf(
            locale,
            "chat.steps_n_time",
            &[("n", &n.to_string()), ("t", d)],
        ),
    }
}

/// Upper bound on the characters a step target carries into the DOM. The
/// header itself truncates with CSS ellipsis; this only keeps a minified
/// one-line input from ballooning the row. Counted in chars, never bytes.
const STEP_TARGET_MAX_CHARS: usize = 200;

/// Tool name and short target (first non-empty input line) for one step, as
/// the settled group header names it: `python · import matplotlib…`.
pub(crate) fn step_tool_target(item: &ChatItem) -> Option<(String, String)> {
    let first_line = |s: &str| -> String {
        s.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .chars()
            .take(STEP_TARGET_MAX_CHARS)
            .collect()
    };
    match item {
        ChatItem::Tool { name, input, .. } => {
            let (_, title) = tool_card_label(name, input);
            let target = if name == "update_plan" {
                String::new()
            } else {
                first_line(input)
            };
            let target = if target == title {
                String::new()
            } else {
                target
            };
            Some((title, target))
        }
        ChatItem::AcpTool {
            title,
            kind,
            content,
            locations,
            ..
        } => Some((
            title.clone(),
            acp_tool_step_detail(kind, content, locations),
        )),
        _ => None,
    }
}

/// Collapsed header for a settled step group that ran tools: one step names
/// the tool and its target, a larger group gives the count and the distinct
/// tool names in the order they first ran.
pub(crate) fn steps_summary(locale: Locale, steps: &[(String, String)]) -> Option<String> {
    match steps {
        [] => None,
        [(tool, target)] if target.is_empty() => Some(tool.clone()),
        [(tool, target)] => Some(format!("{tool} · {target}")),
        _ => {
            let mut tools: Vec<&str> = Vec::new();
            for (tool, _) in steps {
                if !tools.contains(&tool.as_str()) {
                    tools.push(tool);
                }
            }
            Some(tf(
                locale,
                "chat.steps_n_tools",
                &[
                    ("n", &steps.len().to_string()),
                    ("tools", &tools.join(", ")),
                ],
            ))
        }
    }
}

#[cfg(test)]
mod steps_summary_tests {
    use super::{step_tool_target, steps_summary, Locale};
    use crate::dto::ChatItem;

    fn tool(name: &str, input: &str) -> ChatItem {
        ChatItem::Tool {
            name: name.into(),
            ok: Some(true),
            input: input.into(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: Some(24),
        }
    }

    fn targets(items: &[ChatItem]) -> Vec<(String, String)> {
        items.iter().filter_map(step_tool_target).collect()
    }

    #[test]
    fn one_step_names_the_tool_and_its_target() {
        let steps = targets(&[tool(
            "python",
            "\nimport matplotlib.pyplot as plt\nplt.hist(x)",
        )]);
        assert_eq!(
            steps_summary(Locale::Zh, &steps).as_deref(),
            Some("python · import matplotlib.pyplot as plt")
        );
        let steps = targets(&[tool("write_file", "hist_plot.py\nimport numpy")]);
        assert_eq!(
            steps_summary(Locale::En, &steps).as_deref(),
            Some("write_file · hist_plot.py")
        );
        assert_eq!(
            steps_summary(
                Locale::En,
                &targets(&[tool("update_plan", "0/4 steps done")])
            )
            .as_deref(),
            Some("update_plan")
        );
    }

    #[test]
    fn a_group_lists_the_count_and_distinct_tools_in_order() {
        let steps = targets(&[
            tool("write_file", "hist_plot.py"),
            tool("python", "exec(open('hist_plot.py').read())"),
            tool("shell", "rm -f normal_draws.csv"),
            tool("python", "print(1)"),
        ]);
        assert_eq!(
            steps_summary(Locale::Zh, &steps).as_deref(),
            Some("已执行 4 步 · write_file, python, shell")
        );
        assert_eq!(
            steps_summary(Locale::En, &steps).as_deref(),
            Some("Ran 4 steps · write_file, python, shell")
        );
        assert_eq!(steps_summary(Locale::En, &[]), None);
    }

    #[test]
    fn long_targets_are_bounded_on_char_boundaries() {
        let input = "数".repeat(500);
        let (_, target) = step_tool_target(&tool("python", &input)).unwrap();
        assert_eq!(target.chars().count(), super::STEP_TARGET_MAX_CHARS);
        assert!(target.chars().all(|c| c == '数'));
    }
}

#[cfg(test)]
mod steps_title_tests {
    use super::{steps_title, Locale};

    #[test]
    fn folds_the_run_duration_into_settled_step_counts() {
        assert_eq!(
            steps_title(Locale::En, false, false, None, 1, None),
            "Ran 1 step"
        );
        assert_eq!(
            steps_title(Locale::En, false, false, None, 1, Some("2s")),
            "Ran 1 step · 2s"
        );
        assert_eq!(
            steps_title(Locale::Zh, false, false, None, 3, Some("1.4s")),
            "已执行 3 步 · 1.4s"
        );
    }

    #[test]
    fn running_and_done_headers_ignore_the_duration() {
        assert_eq!(
            steps_title(Locale::En, false, true, None, 3, Some("2s")),
            "Working…"
        );
        assert_eq!(
            steps_title(Locale::En, true, false, None, 3, Some("2s")),
            steps_title(Locale::En, true, false, None, 3, None)
        );
    }

    #[test]
    fn explains_when_a_completed_tool_is_waiting_on_the_model() {
        assert_eq!(
            steps_title(
                Locale::En,
                false,
                true,
                Some("The model is consulting its neurons…"),
                1,
                None
            ),
            "Waiting for the model…"
        );
        assert_eq!(
            steps_title(
                Locale::Zh,
                false,
                true,
                Some("模型正在和神经元商量…"),
                1,
                None
            ),
            "等待模型继续…"
        );
    }
}

/// Rows that hold the turn until the user answers an approval prompt.
pub(crate) fn awaits_approval(item: &ChatItem) -> bool {
    matches!(
        item,
        ChatItem::ApprovalPending { .. } | ChatItem::AcpPermission { .. }
    )
}

pub(crate) fn render_steps_group(
    indices: Vec<usize>,
    source: Signal<Vec<ChatItem>>,
    live: bool,
    completed_turn: bool,
    turn_duration_ms: Option<u64>,
    group_id: String,
    disclosure_state: RwSignal<HashMap<String, bool>>,
    search_row: ReadSignal<Option<usize>>,
) -> impl IntoView {
    let locale = use_locale();
    let now = now_ms();
    let (n_tools, tool_total_ms, now_line, waiting_for_model) = source.with_untracked(|items| {
        let selected = || indices.iter().filter_map(|index| items.get(*index));
        let n_tools = selected()
            .filter(|item| matches!(item, ChatItem::Tool { .. } | ChatItem::AcpTool { .. }))
            .count();
        let total_ms = selected()
            .map(|item| match item {
                ChatItem::Tool {
                    duration_ms: Some(duration),
                    ..
                } => *duration,
                ChatItem::Tool {
                    duration_ms: None,
                    started_at_ms: Some(started),
                    ok: None,
                    ..
                } if live => now.saturating_sub(*started),
                _ => 0,
            })
            .sum::<u64>();
        let now_line = live
            .then(|| {
                indices
                    .iter()
                    .rev()
                    .filter_map(|index| items.get(*index))
                    .find_map(step_now_line)
            })
            .flatten();
        let waiting_for_model = live
            && indices
                .iter()
                .rev()
                .filter_map(|index| items.get(*index))
                .find(|item| !matches!(item, ChatItem::Usage { .. } | ChatItem::Compaction { .. }))
                .is_some_and(|item| match item {
                    ChatItem::Tool { ok: Some(_), .. } => true,
                    ChatItem::AcpTool { status, .. } => {
                        status != "pending" && status != "in_progress"
                    }
                    _ => false,
                });
        (n_tools, total_ms, now_line, waiting_for_model)
    });
    // What ran, for a settled group's header (tool + target per step).
    let step_targets = if live || completed_turn {
        Vec::new()
    } else {
        source.with_untracked(|items| {
            indices
                .iter()
                .filter_map(|index| items.get(*index))
                .filter_map(step_tool_target)
                .collect::<Vec<_>>()
        })
    };
    let total_ms =
        turn_duration_ms.unwrap_or_else(|| if completed_turn { 0 } else { tool_total_ms });
    let total_label =
        (total_ms > 0 && (!live || n_tools > 0)).then(|| format_duration_ms(total_ms));
    // A settled group that ran tools is named by what ran (tool + target), so a
    // beginner can tell the steps apart; its duration sits in the meta slot.
    // A bare step-count header reads better with the duration inline; the
    // running and activity-done headers keep it in the right-aligned meta slot,
    // where it doubles as a ticking total.
    let has_summary = !step_targets.is_empty();
    let inline_time = (!completed_turn && !live && !has_summary)
        .then(|| total_label.clone())
        .flatten();
    let meta_label = inline_time.is_none().then_some(total_label).flatten();
    let model_wait_variant = group_id
        .bytes()
        .fold(0usize, |sum, byte| sum + byte as usize)
        % 4;
    let model_wait_message = move || {
        waiting_for_model.then(|| {
            t(
                locale.get(),
                match model_wait_variant {
                    0 => "chat.model_wait_1",
                    1 => "chat.model_wait_2",
                    2 => "chat.model_wait_3",
                    _ => "chat.model_wait_4",
                },
            )
        })
    };
    // A live group whose turn is blocked on an approval card is not running
    // anything: say so instead of a spinner and a ticking duration.
    let awaiting_approval =
        create_memo(move |_| live && source.with(|items| items.iter().any(awaits_approval)));
    let step_targets = store_value(step_targets);
    let title = move || {
        if awaiting_approval.get() {
            return t(locale.get(), "chat.steps_awaiting_approval");
        }
        if has_summary {
            if let Some(summary) =
                step_targets.with_value(|steps| steps_summary(locale.get(), steps))
            {
                return summary;
            }
        }
        steps_title(
            locale.get(),
            completed_turn,
            live,
            model_wait_message().as_deref(),
            n_tools,
            inline_time.as_deref(),
        )
    };
    let title_attr = title.clone();
    let class_group_id = group_id.clone();
    let toggle_group_id = group_id.clone();
    let rows_group_id = group_id;
    let group_open = create_memo(move |_| disclosure_open(disclosure_state, &class_group_id, live));
    let visible_steps = create_rw_signal(100usize);
    let step_count = indices.len();
    let risk_marks = use_context::<RiskMarks>();
    let risk_indices = indices.clone();
    let search_indices = indices.clone();
    let search_group = rows_group_id.clone();
    create_effect(move |_| {
        let Some(index) = search_row.get() else {
            return;
        };
        let Ok(position) = search_indices.binary_search(&index) else {
            return;
        };
        visible_steps.update(|count| *count = (*count).max(step_count - position));
        disclosure_state.update(|state| {
            state.insert(search_group.clone(), true);
            let kind = source.with_untracked(|items| match items.get(index) {
                Some(ChatItem::Assistant { .. }) => "progress",
                _ => "tool",
            });
            state.insert(format!("{search_group}:{kind}:{index}"), true);
        });
    });
    // A settled group can contain failed or interrupted tools. Keep those
    // neutral instead of turning their activity indicator into a success tick.
    let settled_ok = source.with_untracked(|items| {
        indices
            .iter()
            .filter_map(|index| items.get(*index))
            .all(|item| match item {
                ChatItem::Tool { ok, .. } => *ok == Some(true),
                ChatItem::AcpTool { status, .. } => status == "completed",
                _ => true,
            })
    });
    view! {
        <div class="steps"
            class=("activity-summary", completed_turn)
            class=("is-live", live)
            class:open=move || group_open.get()>
            <button type="button" class="steps-head"
                aria-expanded=move || group_open.get().to_string()
                on:click=move |_| {
                toggle_disclosure(disclosure_state, &toggle_group_id, live)
            }>
                <span class="steps-indicator" class:running=move || live && !awaiting_approval.get()
                    data-testid="steps-indicator"
                    data-state=move || if awaiting_approval.get() { "awaiting" } else if live { "running" } else if settled_ok { "complete" } else { "stopped" }
                    aria-hidden="true">
                    {move || compose_icon(if awaiting_approval.get() { "circle-alert" } else if live { "activity-orbit" } else if settled_ok { "circle-check" } else { "circle-minus" })}
                </span>
                <span class="steps-copy">
                    <span class="steps-title" class:is-summary=has_summary
                        data-testid="steps-title"
                        title=move || has_summary.then(|| title_attr())>{title}</span>
                    {move || (waiting_for_model && !awaiting_approval.get()).then(|| view! {
                        <span class="steps-note" data-testid="steps-wait-note">{model_wait_message}</span>
                    })}
                </span>
                {move || now_line.clone().filter(|_| !waiting_for_model && !awaiting_approval.get()).map(|text| view! { <span class="steps-now">{text}</span> })}
                {move || meta_label.clone().filter(|_| !awaiting_approval.get()).map(|label| view! { <span class="steps-meta">{label}</span> })}
                {move || {
                    // A folded group still says that steps inside carry notes.
                    let notes = risk_marks.map_or(0, |marks| marks.0.with(|rows| {
                        risk_indices.iter().filter_map(|index| rows.get(index)).map(Vec::len).sum::<usize>()
                    }));
                    (notes > 0).then(|| view! {
                        <span class="steps-risk" data-testid="steps-risk"
                            title=move || tf(locale.get(), "risk.notes_n", &[("n", &notes.to_string())])>
                            {compose_icon("triangle-alert")}{notes}
                        </span>
                    })
                }}
                <span class="steps-chevron" aria-hidden="true">{compose_icon("chevron-right")}</span>
            </button>
            {move || group_open.get().then(|| view! {
                <div class="steps-body">
                    {move || (visible_steps.get() < step_count).then(|| view! {
                        <button type="button" class="steps-more" on:click=move |_| visible_steps.update(|count| *count += 100)>
                            {move || t(locale.get(), "chat.steps_earlier")}
                        </button>
                    })}
                    {render_step_rows(
                        &indices[indices.len().saturating_sub(visible_steps.get())..],
                        source,
                        live,
                        &rows_group_id,
                        disclosure_state,
                        locale,
                        now,
                    )
                }</div>
            })}
        </div>
    }
}

fn render_step_rows(
    indices: &[usize],
    source: Signal<Vec<ChatItem>>,
    live: bool,
    group_id: &str,
    disclosure_state: RwSignal<HashMap<String, bool>>,
    locale: ReadSignal<Locale>,
    now: u64,
) -> View {
    indices
        .iter()
        .copied()
        .map(|index| {
            render_step_row(
                source,
                index,
                index,
                live,
                group_id,
                disclosure_state,
                locale,
                now,
            )
        })
        .collect_view()
}

#[allow(clippy::too_many_arguments)]
fn render_step_row(
    source: Signal<Vec<ChatItem>>,
    index: usize,
    position: usize,
    live: bool,
    group_id: &str,
    disclosure_state: RwSignal<HashMap<String, bool>>,
    locale: ReadSignal<Locale>,
    now: u64,
) -> View {
    source.with_untracked(|items| match items.get(index) {
        Some(ChatItem::Assistant { text, .. }) => {
            let step_id = format!("{group_id}:progress:{position}");
            let toggle_id = step_id.clone();
            let detail = text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim()
                .chars()
                .take(100)
                .collect::<String>();
            let step_open = create_memo(move |_| {
                disclosure_open(disclosure_state, &step_id, false)
            });
            view! {
                <div class="step step-progress" data-step-index=index.to_string() class:open=move || step_open.get()>
                    <button type="button" class="step-head"
                        aria-expanded=move || step_open.get().to_string()
                        on:click=move |_| toggle_disclosure(disclosure_state, &toggle_id, false)>
                        <span class="step-icon progress"></span>
                        <span class="step-name">{move || t(locale.get(), "chat.progress")}</span>
                        <span class="step-detail">{detail}</span>
                    </button>
                    {move || step_open.get().then(|| {
                        let text = source.with_untracked(|items| match items.get(index) {
                            Some(ChatItem::Assistant { text, .. }) => text.clone(),
                            _ => String::new(),
                        });
                        // A progress message is sealed as soon as the following
                        // reasoning/tool event arrives. Render that completed
                        // step as Markdown immediately even while the overall
                        // turn is still live, so Markdown constructs do not
                        // remain source text until `Done`.
                        let class = if live {
                            "step-progress-body body md streaming"
                        } else {
                            "step-progress-body body md"
                        };
                        view! { <div class=class inner_html=md_to_html(&text)></div> }.into_view()
                    })}
                </div>
            }
            .into_view()
        }
        Some(ChatItem::Reasoning(_)) => {
            let step_id = format!("{group_id}:reasoning:{position}");
            let toggle_id = step_id.clone();
            let step_open = create_memo(move |_| {
                disclosure_open(disclosure_state, &step_id, false)
            });
            view! {
                <div class="step step-think" class:open=move || step_open.get()>
                    <button type="button" class="step-head"
                        aria-expanded=move || step_open.get().to_string()
                        on:click=move |_| toggle_disclosure(disclosure_state, &toggle_id, false)>
                        <span class="step-icon think"></span>
                        <span class="step-name">{move || t(locale.get(), "chat.thinking")}</span>
                    </button>
                    {move || step_open.get().then(|| {
                        let text = source.with_untracked(|items| match items.get(index) {
                            Some(ChatItem::Reasoning(text)) => text.clone(),
                            _ => String::new(),
                        });
                        view! { <div class="step-think-body">{text}</div> }
                    })}
                </div>
            }
            .into_view()
        }
        Some(ChatItem::Tool {
            name,
            ok,
            input,
            output,
            started_at_ms,
            duration_ms,
        }) => {
            let step_id = format!("{group_id}:tool:{position}");
            if name == "update_plan" {
                return render_execution_plan(input, output, *ok, *duration_ms, step_id, disclosure_state);
            }
            let automatic = ok.is_none() && live;
            let toggle_id = step_id.clone();
            let (badge_key, title) = tool_card_label(name, input);
            let mut detail = input
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("")
                .trim()
                .chars()
                .take(80)
                .collect::<String>();
            if detail == title {
                detail.clear();
            }
            // Counting an ever-growing stdout tail per chunk is quadratic. The
            // final card still reports its settled line count.
            let lines = if ok.is_some() && !output.is_empty() {
                output.lines().count()
            } else {
                0
            };
            let has_input = !input.is_empty();
            let has_output = !output.is_empty();
            let has_body = has_input || has_output;
            let completed_card = submitted_run_id(name, output)
                .zip(use_context::<CompletedRunCards>())
                .map(|(id, context)| {
                    let owner_id = id.clone();
                    let owned = create_memo(move |_| {
                        context
                            .owners
                            .with(|owners| owners.get(&owner_id) == Some(&index))
                    });
                    (id, context, owned)
                });
            let icon = match ok {
                Some(true) => view! { <span class="step-icon ok">{crate::app_support::compose_icon("check")}</span> }.into_view(),
                Some(false) => view! { <span class="step-icon fail">{crate::app_support::compose_icon("close")}</span> }.into_view(),
                None => view! { <span class="step-icon run"><span class="run-dot"></span></span> }.into_view(),
            };
            let meta = step_tool_meta(
                locale.get(),
                *duration_ms,
                *started_at_ms,
                *ok,
                lines,
                now,
            )
            .map(|text| view! { <span class="step-meta">{text}</span> });
            let step_open = create_memo(move |_| {
                has_body && disclosure_open(disclosure_state, &step_id, automatic)
            });
            view! {
                <div class="step" data-step-index=index.to_string() class:open=move || step_open.get() class=("no-body", !has_body)>
                    <button type="button" class="step-head" disabled=!has_body
                        aria-expanded=move || step_open.get().to_string()
                        on:click=move |_| {
                            if has_body {
                                toggle_disclosure(disclosure_state, &toggle_id, automatic)
                            }
                        }>
                        {icon}
                        {badge_key.map(|key| view! {
                            <span class="tool-badge">{move || t(locale.get(), key)}</span>
                        })}
                        <span class="step-name">{title}</span>
                        {(!detail.is_empty()).then(|| view! { <span class="step-detail">{detail}</span> })}
                        {meta}
                    </button>
                    {risk_marks_slot(index)}
                    {move || step_open.get().then(|| {
                        let (input, output) = source.with_untracked(|items| match items.get(index) {
                            Some(ChatItem::Tool { input, output, .. }) => (input.clone(), output.clone()),
                            _ => (String::new(), String::new()),
                        });
                        view! {
                            <div class="step-body">
                                {completed_card.clone().map(|(id, context, owned)| {
                                    let output = output.clone();
                                    view! {
                                        {move || owned.get().then(|| view! {
                                            <div class="completed-run-monitor" data-testid="completed-run-monitor">
                                                <RunMonitorCard run_id=id.clone() runs=context.runs
                                                    clock=context.clock tool_ok=None tool_output=output.clone()
                                                    dismissed_runs=context.dismissed embedded=true />
                                            </div>
                                        })}
                                    }
                                })}
                                {has_input.then(|| view! { <pre class="tool-input">{input}</pre> })}
                                {has_output.then(|| view! { <pre class="tool-output">{output}</pre> })}
                            </div>
                        }
                    })}
                </div>
            }
            .into_view()
        }
        Some(ChatItem::AcpTool {
            call_id,
            title,
            kind,
            status,
            content,
            locations,
            ..
        }) => {
            let failed = status == "failed";
            let done = matches!(status.as_str(), "completed" | "failed");
            let stable_part = if call_id.is_empty() {
                format!("position-{position}")
            } else {
                call_id.clone()
            };
            let step_id = format!("{group_id}:acp:{stable_part}");
            let automatic = !done && live;
            let toggle_id = step_id.clone();
            let detail = acp_tool_step_detail(kind, content, locations);
            let has_body = !locations.trim().is_empty()
                || (!content.trim().is_empty() && !acp_tool_is_terminal_stub(content));
            let icon = if failed {
                view! { <span class="step-icon fail">{crate::app_support::compose_icon("close")}</span> }.into_view()
            } else if done {
                view! { <span class="step-icon ok">{crate::app_support::compose_icon("check")}</span> }.into_view()
            } else {
                view! { <span class="step-icon run"><span class="run-dot"></span></span> }.into_view()
            };
            let meta = (!done).then(|| status.clone());
            let title = title.clone();
            let status = status.clone();
            let step_open = create_memo(move |_| {
                has_body && disclosure_open(disclosure_state, &step_id, automatic)
            });
            view! {
                <div class="step acp-tool" data-testid="acp-tool" data-status=status
                    class:open=move || step_open.get() class=("no-body", !has_body)>
                    <button type="button" class="step-head" disabled=!has_body
                        aria-expanded=move || step_open.get().to_string()
                        on:click=move |_| {
                            if has_body {
                                toggle_disclosure(disclosure_state, &toggle_id, automatic)
                            }
                        }>
                        {icon}
                        <span class="step-name">{title}</span>
                        {(!detail.is_empty()).then(|| view! { <span class="step-detail">{detail}</span> })}
                        {meta.map(|text| view! { <span class="step-meta">{text}</span> })}
                    </button>
                    {risk_marks_slot(index)}
                    {move || step_open.get().then(|| {
                        let body = source.with_untracked(|items| match items.get(index) {
                            Some(ChatItem::AcpTool { content, locations, .. }) => {
                                acp_tool_step_body(content, locations)
                            }
                            _ => String::new(),
                        });
                        view! { <div class="step-body"><pre class="tool-output">{body}</pre></div> }
                    })}
                </div>
            }
            .into_view()
        }
        Some(item @ (ChatItem::Usage { .. } | ChatItem::Compaction { .. })) => {
            view! { <div class=class_for(item)>{render_process_metadata(item, locale)}</div> }.into_view()
        }
        _ => view! {}.into_view(),
    })
}

// Shared by standalone metadata rows and metadata between folded phases.
fn render_process_metadata(item: &ChatItem, locale: ReadSignal<Locale>) -> View {
    match item {
        ChatItem::Usage {
            input,
            output,
            reasoning,
            cached,
            ..
        } => {
            let (input, output, reasoning, cached) = (*input, *output, *reasoning, *cached);
            view! {
                <div class="usage-line" title=move || t(locale.get(), "msg.usage_title")>
                    {move || {
                        let loc = locale.get();
                        let mut s = tf(loc, "msg.usage", &[
                            ("in", &fmt_tokens(input)),
                            ("out", &fmt_tokens(output)),
                        ]);
                        if cached > 0 {
                            s.push_str(&tf(loc, "msg.usage.cached", &[("c", &fmt_tokens(cached))]));
                        }
                        if reasoning > 0 {
                            s.push_str(&tf(loc, "msg.usage.reasoning", &[("r", &fmt_tokens(reasoning))]));
                        }
                        s
                    }}
                </div>
            }.into_view()
        }
        ChatItem::Compaction {
            before,
            after,
            strategy,
            epoch,
            checkpoint,
            kept_from_user_index,
            undone,
            can_undo,
            undo_reason,
        } => render_compaction_row(
            *before,
            *after,
            strategy,
            *epoch,
            checkpoint.clone(),
            *kept_from_user_index,
            *undone,
            *can_undo,
            undo_reason.clone(),
            locale,
        ),
        _ => view! {}.into_view(),
    }
}

fn render_compaction_row(
    before: usize,
    after: usize,
    strategy: &str,
    epoch: Option<u64>,
    checkpoint: Option<String>,
    kept_from_user_index: Option<usize>,
    undone: bool,
    can_undo: bool,
    undo_reason: Option<String>,
    locale: ReadSignal<Locale>,
) -> View {
    if strategy == "auto_continue" {
        let count = before.to_string();
        let limit = after.to_string();
        return view! {
            <div class="context-compaction-flag auto" data-testid="auto-continue-flag">
                {compose_icon("sync")}
                <span>{move || tf(
                    locale.get(),
                    "chat.auto_continued",
                    &[("count", count.as_str()), ("limit", limit.as_str())],
                )}</span>
            </div>
        }
        .into_view();
    }
    if strategy == crate::dto::NEW_DISCUSSION_STRATEGY {
        // A divider, not a compaction card: no counts, checkpoint or undo.
        return view! {
            <div class="discussion-divider" role="separator" data-testid="discussion-divider">
                <span>
                    {compose_icon("message-plus")}
                    <span>{move || t(locale.get(), "chat.new_discussion_divider")}</span>
                </span>
            </div>
        }
        .into_view();
    }
    let automatic = strategy == "auto";
    let strategy_key = if automatic {
        "chat.compaction_strategy_auto"
    } else {
        "chat.compaction_strategy_manual"
    };
    let counts = format!(
        "{} → {} tokens",
        fmt_tokens(before as u64),
        fmt_tokens(after as u64)
    );
    let reduction = (before > after).then(|| {
        let percent = ((before - after) as f64 / before as f64 * 100.0).round();
        format!("{percent:.0}")
    });
    let checkpoint_html = checkpoint
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .map(md_to_html);
    let expanded = create_rw_signal(false);
    window_capture_escape(move || {
        if !expanded.get() {
            return false;
        }
        expanded.set(false);
        true
    });
    let undo_reason_key = undo_reason.as_deref().map(compaction_undo_reason_key);
    let actions = use_context::<CompactionRowActions>();
    let undo_compaction = actions.map(|actions| actions.undo);
    let rewind_before = actions.map(|actions| actions.rewind_before);
    view! {
        <div
            class="context-compaction-status context-compaction-complete"
            class:undone=undone
            data-testid="context-compaction-flag"
            data-undone=undone.to_string()
        >
            <button
                type="button"
                class="context-compaction-toggle"
                data-testid="context-compaction-expand"
                aria-expanded=move || expanded.get().to_string()
                title=move || t(
                    locale.get(),
                    if expanded.get() { "chat.compaction_collapse" } else { "chat.compaction_expand" },
                )
                on:click=move |_| expanded.update(|open| *open = !*open)
            >
                <span class="context-compaction-mark" aria-hidden="true">{compose_icon("check")}</span>
                <span class="context-compaction-copy">
                    <strong>{move || t(
                        locale.get(),
                        if undone {
                            "chat.compaction_undone"
                        } else if automatic {
                            "chat.context_auto_compacted"
                        } else {
                            "chat.context_compacted"
                        },
                    )}</strong>
                    <span class="context-compaction-detail">
                        <span class="context-compaction-count">{counts}</span>
                        {reduction.map(|percent| view! {
                            <span class="context-compaction-reduction">{move || tf(locale.get(), "chat.compaction_reduction", &[("percent", &percent)])}</span>
                        })}
                    </span>
                </span>
                <span class="context-compaction-chevron" aria-hidden="true">
                    {move || compose_icon(if expanded.get() { "chevron-up" } else { "chevron-down" })}
                </span>
                <span class="context-compaction-rule" aria-hidden="true"></span>
            </button>
            {move || expanded.get().then(|| {
                let checkpoint_html = checkpoint_html.clone();
                let undo_reason_key = undo_reason_key;
                view! {
                    <div class="context-compaction-details" data-testid="context-compaction-details">
                        {checkpoint_html.map(|html| view! {
                            <div class="context-compaction-checkpoint">
                                <span class="context-compaction-checkpoint-label">{move || t(locale.get(), "chat.compaction_checkpoint")}</span>
                                <div class="md" inner_html=html></div>
                            </div>
                        })}
                        <div class="context-compaction-meta">
                            <span>{move || tf(
                                locale.get(),
                                "chat.compaction_strategy",
                                &[("strategy", &t(locale.get(), strategy_key))],
                            )}</span>
                            {epoch.map(|epoch| view! {
                                <span>{move || tf(locale.get(), "chat.compaction_epoch", &[("epoch", &epoch.to_string())])}</span>
                            })}
                            {kept_from_user_index.map(|index| {
                                let turn = (index + 1).to_string();
                                view! {
                                    <span>{move || tf(locale.get(), "chat.compaction_kept_from", &[("turn", turn.as_str())])}</span>
                                }
                            })}
                        </div>
                        <div class="context-compaction-actions">
                            <button
                                type="button"
                                class="tool-btn"
                                data-testid="undo-compaction"
                                disabled=!can_undo
                                title=move || undo_reason_key.map(|key| t(locale.get(), key)).unwrap_or_default()
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    if !can_undo {
                                        return;
                                    }
                                    if let Some(undo) = undo_compaction {
                                        undo.call(epoch.unwrap_or(0));
                                    }
                                }
                            >
                                {compose_icon("undo-compact")}
                                <span>{move || t(locale.get(), "chat.compaction_undo")}</span>
                            </button>
                            {kept_from_user_index.and_then(|index| rewind_before.map(|rewind| view! {
                                <button
                                    type="button"
                                    class="tool-btn"
                                    data-testid="rewind-before-compact"
                                    disabled=undone
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        rewind.call(index);
                                    }
                                >
                                    {compose_icon("arrow-left")}
                                    <span>{move || t(locale.get(), "chat.compaction_rewind")}</span>
                                </button>
                            }))}
                        </div>
                    </div>
                }
            })}
        </div>
    }
    .into_view()
}

/// Latest step of a live run as "name · detail", shown in the collapsed
/// steps header so folding the panel hides detail, not progress.
#[cfg(test)]
pub(crate) fn steps_now_line(items: &[ChatItem]) -> Option<String> {
    items.iter().rev().find_map(step_now_line)
}

/// Results carry the authoritative checklist. Before they arrive the existing
/// tool preview contains only counts, so never invent step titles or treat a
/// successful plan update as successful execution of its steps.
fn execution_plan_data(
    input: &str,
    output: &str,
    ok: Option<bool>,
) -> (Vec<(&'static str, String)>, Option<(usize, usize)>) {
    let steps = if ok == Some(true) {
        parse_plan_steps(output)
    } else {
        vec![]
    };
    let counts = if !steps.is_empty() {
        Some((
            steps.iter().filter(|(status, _)| *status == "done").count(),
            steps.len(),
        ))
    } else if ok.is_none() {
        input.trim().strip_suffix(" steps done").and_then(|value| {
            let (done, total) = value.split_once('/')?;
            let (done, total) = (done.parse::<usize>().ok()?, total.parse::<usize>().ok()?);
            (total > 0 && done <= total).then_some((done, total))
        })
    } else {
        None
    };
    (steps, counts)
}

/// The composer follows the latest accepted snapshot in the current user turn.
/// Pending/rejected updates must not replace accepted progress; queued messages
/// must not hide it before their turn actually starts.
fn composer_plan_steps(items: &[ChatItem]) -> Vec<(&'static str, String)> {
    for item in items.iter().rev() {
        match item {
            ChatItem::User(_) => break,
            ChatItem::Tool {
                name,
                ok: Some(true),
                output,
                ..
            } if name == "update_plan" => {
                return parse_plan_steps(output);
            }
            _ => {}
        }
    }
    vec![]
}

fn plan_step_status_key(status: &str) -> &'static str {
    match status {
        "done" => "execution_plan.done",
        "running" => "execution_plan.running",
        "unfinished" => "execution_plan.unfinished",
        "cancelled" => "execution_plan.cancelled",
        _ => "execution_plan.pending",
    }
}

fn plan_step_icon(status: &str) -> &'static str {
    match status {
        "done" => "circle-check",
        "running" => "activity-orbit",
        "cancelled" => "circle-minus",
        _ => "circle",
    }
}

fn composer_plan_dismiss_key(session_id: Option<&str>, steps: &[(&str, String)]) -> String {
    let mut key = session_id.unwrap_or_default().to_string();
    key.push('\n');
    for (status, text) in steps {
        key.push_str(status);
        key.push('\0');
        key.push_str(text);
        key.push('\n');
    }
    key
}

#[component]
pub(crate) fn ComposerPlanProgress(
    items: RwSignal<Vec<ChatItem>>,
    busy: RwSignal<bool>,
    session_id: RwSignal<Option<String>>,
) -> impl IntoView {
    let locale = use_locale();
    let open = create_rw_signal(false);
    let dismissed = create_rw_signal(None::<String>);
    // Equality prevents unrelated token/tool events from restarting animations.
    let steps = create_memo(move |_| items.with(|items| composer_plan_steps(items)));
    let done = create_memo(move |_| {
        steps.with(|steps| steps.iter().filter(|(status, _)| *status == "done").count())
    });
    let total = create_memo(move |_| steps.with(Vec::len));
    let complete = create_memo(move |_| total.get() > 0 && done.get() == total.get());
    let current = create_memo(move |_| {
        steps.with(|steps| {
            steps
                .iter()
                .find(|(status, _)| *status == "running")
                .or_else(|| steps.iter().find(|(status, _)| *status == "pending"))
                .cloned()
        })
    });
    let animating = create_memo(move |_| {
        busy.get() && current.get().is_some_and(|(status, _)| status == "running")
    });
    let plan_key = create_memo(move |_| {
        steps.with(|steps| composer_plan_dismiss_key(session_id.get().as_deref(), steps))
    });
    let hidden = create_memo(move |_| dismissed.get().as_deref() == Some(plan_key.get().as_str()));
    create_effect(move |_| {
        if total.get() == 0 {
            open.set(false);
        }
    });
    view! {
        <Show when=move || { total.get() > 0 && !hidden.get() }>
            <section class="composer-plan-progress" data-testid="composer-plan-progress"
                class:is-running=move || animating.get() class:is-complete=move || complete.get()
                class:is-open=move || open.get()
                aria-label=move || t(locale.get(), "execution_plan.title")>
                <div class="composer-plan-head">
                    <button type="button" class="composer-plan-toggle" data-testid="composer-plan-toggle"
                        aria-expanded=move || open.get().to_string()
                        on:click=move |_| open.update(|open| *open = !*open)>
                        <span class="composer-plan-mark" aria-hidden="true">
                            {move || compose_icon(if complete.get() { "circle-check" } else if animating.get() { "activity-orbit" } else { "plan" })}
                        </span>
                        <div class="composer-plan-copy" role="status" aria-live="polite" aria-atomic="true">
                            <div class="composer-plan-summary">
                                <span class="composer-plan-label">{move || t(locale.get(), if complete.get() {
                                    "execution_plan.complete"
                                } else if current.get().is_none() {
                                    "execution_plan.ended"
                                } else if !busy.get() {
                                    "execution_plan.idle"
                                } else { "execution_plan.title" })}</span>
                                <span class="composer-plan-count">{move || tf(locale.get(), "execution_plan.count", &[("done", &done.get().to_string()), ("total", &total.get().to_string())])}</span>
                            </div>
                            <For each=move || {
                                if open.get() { Vec::new() } else { current.get().into_iter().collect() }
                            } key=|step| step.clone()
                                children=move |(_, text)| view! {
                                    <div class="composer-plan-current" title=text.clone()>{text}</div>
                                } />
                        </div>
                        <span class="execution-plan-chevron" class:expanded=move || open.get() aria-hidden="true">{compose_icon("chevron-right")}</span>
                    </button>
                    {move || complete.get().then(|| {
                        let tip = t(locale.get(), "execution_plan.dismiss");
                        view! {
                            <button type="button" class="composer-plan-dismiss" data-testid="composer-plan-dismiss"
                                title=tip.clone() aria-label=tip
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    dismissed.set(Some(plan_key.get_untracked()));
                                    open.set(false);
                                }>{compose_icon("close")}</button>
                        }
                    })}
                </div>
                {move || open.get().then(|| {
                    let rows = steps.get();
                    view! {
                        <ol class="execution-plan-list composer-plan-steps" data-testid="composer-plan-steps">
                            {rows.into_iter().map(|(status, text)| {
                                // Keep the recorded progress intact; a stopped
                                // turn cannot have a currently running step.
                                let display_status = move || {
                                    if status == "running" && !busy.get() { "unfinished" } else { status }
                                };
                                view! {
                                    <li data-status=display_status>
                                        <span class="execution-plan-mark" aria-hidden="true">{move || compose_icon(plan_step_icon(display_status()))}</span>
                                        <span class="execution-plan-text">{text}</span>
                                        <span class="execution-plan-status">{move || t(locale.get(), plan_step_status_key(display_status()))}</span>
                                    </li>
                                }
                            }).collect_view()}
                        </ol>
                    }
                })}
                <div class="composer-plan-track" role="progressbar"
                    aria-label=move || t(locale.get(), "execution_plan.progress")
                    aria-valuemin="0" aria-valuemax=move || total.get().to_string()
                    aria-valuenow=move || done.get().to_string()>
                    <span style:width=move || format!("{}%", done.get() as f64 / total.get().max(1) as f64 * 100.0)></span>
                </div>
            </section>
        </Show>
    }
}

fn render_execution_plan(
    input: &str,
    output: &str,
    ok: Option<bool>,
    duration_ms: Option<u64>,
    id: String,
    disclosure_state: RwSignal<HashMap<String, bool>>,
) -> View {
    let locale = use_locale();
    let (steps, counts) = execution_plan_data(input, output, ok);
    let complete = !steps.is_empty() && steps.iter().all(|(status, _)| *status == "done");
    let automatic = !complete;
    let toggle_id = id.clone();
    let details_id = format!("{id}:details");
    let details_toggle_id = store_value(details_id.clone());
    let open = create_memo(move |_| disclosure_open(disclosure_state, &id, automatic));
    let details_open = create_memo(move |_| disclosure_open(disclosure_state, &details_id, false));
    let steps = store_value(steps);
    let input = store_value(input.to_string());
    let output = store_value(output.to_string());
    let title_key = if ok == Some(false) {
        "execution_plan.failed"
    } else if complete {
        "execution_plan.complete"
    } else {
        "execution_plan.title"
    };
    let status_key = match ok {
        None => "execution_plan.updating",
        Some(true) => "execution_plan.updated",
        Some(false) => "execution_plan.failed",
    };
    view! {
        <article class="execution-plan" class:failed=ok == Some(false) data-testid="execution-plan">
            <button type="button" class="execution-plan-head" aria-expanded=move || open.get().to_string()
                on:click=move |_| toggle_disclosure(disclosure_state, &toggle_id, automatic)>
                <span class="execution-plan-icon" aria-hidden="true">{compose_icon(if complete { "circle-check" } else { "plan" })}</span>
                <span class="execution-plan-title">{move || t(locale.get(), title_key)}</span>
                {counts.map(|(done, total)| view! {
                    <span class="execution-plan-count">{move || tf(locale.get(), "execution_plan.count", &[("done", &done.to_string()), ("total", &total.to_string())])}</span>
                })}
                <span class="execution-plan-chevron" class:expanded=move || open.get() aria-hidden="true">{compose_icon("chevron-right")}</span>
            </button>
            {move || open.get().then(|| view! {
                <div class="execution-plan-body">
                    {(!steps.get_value().is_empty()).then(|| {
                        let (done, total) = counts.unwrap();
                        view! {
                            <div class="execution-plan-progress" role="progressbar"
                                aria-label=move || t(locale.get(), "execution_plan.progress")
                                aria-valuenow=done.to_string() aria-valuemin="0" aria-valuemax=total.to_string()>
                                {steps.get_value().into_iter().map(|(status, _)| view! { <span class=status></span> }).collect_view()}
                            </div>
                            <ol class="execution-plan-list">
                                {steps.get_value().into_iter().map(|(status, text)| {
                                    let key = plan_step_status_key(status);
                                    view! {
                                        <li data-status=status>
                                            <span class="execution-plan-mark" aria-hidden="true">{compose_icon(plan_step_icon(status))}</span>
                                            <span class="execution-plan-text">{text}</span>
                                            <span class="execution-plan-status">{move || t(locale.get(), key)}</span>
                                        </li>
                                    }
                                }).collect_view()}
                            </ol>
                        }
                    })}
                    {steps.get_value().is_empty().then(|| view! {
                        <p class="execution-plan-notice" role=if ok == Some(false) { "alert" } else { "status" }>
                            {move || if ok == Some(false) && !output.get_value().is_empty() { output.get_value() } else { t(locale.get(), if ok == Some(true) { "execution_plan.unavailable" } else { status_key }).to_string() }}
                        </p>
                    })}
                    <div class="execution-plan-details">
                        <button type="button" class="execution-plan-details-toggle"
                            aria-expanded=move || details_open.get().to_string()
                            on:click=move |_| toggle_disclosure(disclosure_state, &details_toggle_id.get_value(), false)>
                            {move || t(locale.get(), "execution_plan.details")}
                            <span class="execution-plan-chevron" class:expanded=move || details_open.get() aria-hidden="true">{compose_icon("chevron-right")}</span>
                        </button>
                        {move || details_open.get().then(|| view! {
                            <div class="execution-plan-raw">
                                <div class="execution-plan-meta"><code>"update_plan"</code><span>{move || t(locale.get(), status_key)}</span>
                                    {duration_ms.map(|ms| view! { <span>{if ms == 0 { "< 1 ms".to_string() } else { format_duration_ms(ms) }}</span> })}
                                </div>
                                {(!input.get_value().is_empty()).then(|| view! { <pre>{input.get_value()}</pre> })}
                                {(!output.get_value().is_empty()).then(|| view! { <pre>{output.get_value()}</pre> })}
                            </div>
                        })}
                    </div>
                </div>
            })}
        </article>
    }.into_view()
}

#[cfg(test)]
mod execution_plan_tests {
    use super::{composer_plan_dismiss_key, composer_plan_steps, execution_plan_data};
    use crate::dto::ChatItem;

    #[test]
    fn composer_plan_uses_accepted_current_turn_and_ignores_queued_followups() {
        let plan = |ok, output: &str| ChatItem::Tool {
            name: "update_plan".into(),
            ok,
            input: String::new(),
            output: output.into(),
            started_at_ms: None,
            duration_ms: None,
        };
        let mut items = vec![
            ChatItem::User("Analyze".into()),
            plan(Some(true), "[x] Inspect\n[~] Analyze"),
            ChatItem::QueuedUser {
                id: 1,
                text: "Next task".into(),
            },
            plan(None, ""),
            plan(Some(false), "[x] Incorrect completion"),
        ];
        assert_eq!(
            composer_plan_steps(&items),
            vec![("done", "Inspect".into()), ("running", "Analyze".into())]
        );
        items.push(plan(Some(true), "Steps unavailable"));
        assert!(composer_plan_steps(&items).is_empty());
        items.push(plan(Some(true), "[x] Finished"));
        assert_eq!(
            composer_plan_steps(&items),
            vec![("done", "Finished".into())]
        );
        items.push(ChatItem::User("Next task".into()));
        assert!(composer_plan_steps(&items).is_empty());
    }

    #[test]
    fn composer_plan_dismiss_key_is_scoped_to_session_and_steps() {
        let steps = vec![("done", "Inspect".into()), ("done", "Write".into())];
        let key = composer_plan_dismiss_key(Some("s-a"), &steps);
        assert_eq!(key, composer_plan_dismiss_key(Some("s-a"), &steps));
        assert_ne!(key, composer_plan_dismiss_key(Some("s-b"), &steps));
        assert_ne!(
            key,
            composer_plan_dismiss_key(Some("s-a"), &[("done", "Inspect".into())])
        );
    }

    #[test]
    fn result_steps_replace_preview_counts_and_keep_cancelled_separate() {
        let (steps, counts) = execution_plan_data(
            "0/4 steps done",
            "Plan (4 steps):\n[x] Inspect data\n[~] Run analysis\n  keep this continuation\n[ ] Write report\n[-] Extra analysis",
            Some(true),
        );
        assert_eq!(counts, Some((1, 4)));
        assert_eq!(
            steps[1],
            ("running", "Run analysis\n  keep this continuation".into())
        );
        assert_eq!(steps[3].0, "cancelled");
    }

    #[test]
    fn pending_and_failed_updates_never_invent_completed_work() {
        assert_eq!(
            execution_plan_data("0/4 steps done", "", None),
            (vec![], Some((0, 4)))
        );
        for preview in ["", "4/0 steps done", "5/4 steps done", "x/4 steps done"] {
            assert_eq!(execution_plan_data(preview, "", None), (vec![], None));
        }
        assert_eq!(
            execution_plan_data("4/4 steps done", "[x] Refused step", Some(false)),
            (vec![], None)
        );
        assert_eq!(
            execution_plan_data("4/4 steps done", "4/4 steps done", Some(true)),
            (vec![], None)
        );
    }

    #[test]
    fn structured_steps_preserve_nested_checklists() {
        let output = serde_json::json!({"v": 1, "steps": [
            {"status": "completed", "content": "Check example\n```text\n[ ] nested item\n```"},
            {"status": "pending", "content": "Write report"}
        ]})
        .to_string();
        let (steps, counts) = execution_plan_data("", &output, Some(true));
        assert_eq!(counts, Some((1, 2)));
        assert!(steps[0].1.contains("[ ] nested item"));
    }
}

fn step_now_line(item: &ChatItem) -> Option<String> {
    let first_line = |s: &str| -> String {
        s.lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .chars()
            .take(80)
            .collect()
    };
    match item {
        // The dedicated card already explains the plan; don't repeat the raw
        // tool name and preview in its activity-group header.
        ChatItem::Tool { name, .. } if name == "update_plan" => None,
        ChatItem::Tool { name, input, .. } => {
            let (_, title) = tool_card_label(name, input);
            let detail = first_line(input);
            Some(if detail.is_empty() || detail == title {
                title
            } else {
                format!("{title} · {detail}")
            })
        }
        ChatItem::AcpTool {
            title,
            kind,
            content,
            locations,
            ..
        } => {
            let detail = acp_tool_step_detail(kind, content, locations);
            Some(if detail.is_empty() {
                title.clone()
            } else {
                format!("{title} · {detail}")
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod steps_now_line_tests {
    use super::steps_now_line;
    use crate::dto::ChatItem;

    fn tool(name: &str, input: &str) -> ChatItem {
        ChatItem::Tool {
            name: name.into(),
            ok: None,
            input: input.into(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: None,
        }
    }

    #[test]
    fn shows_latest_step() {
        let items = vec![
            ChatItem::Reasoning("hmm".into()),
            tool("python", "\nfrom pypdf import PdfReader\nmore"),
        ];
        assert_eq!(
            steps_now_line(&items),
            Some("python · from pypdf import PdfReader".into())
        );
        assert_eq!(steps_now_line(&[ChatItem::Reasoning("hmm".into())]), None);
        assert_eq!(
            steps_now_line(&[tool("update_plan", "0/4 steps done")]),
            None
        );
        assert_eq!(steps_now_line(&[]), None);
    }
}

pub(crate) fn acp_tool_is_terminal_stub(content: &str) -> bool {
    let trimmed = content.trim();
    trimmed.starts_with('[') && trimmed.contains("\"terminalId\"") && !trimmed.contains('\n')
}

pub(crate) fn acp_tool_step_detail(kind: &str, content: &str, locations: &str) -> String {
    let from_locations = locations
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    if !from_locations.is_empty() {
        return from_locations.chars().take(80).collect();
    }
    if acp_tool_is_terminal_stub(content) || content.trim().is_empty() {
        return kind.chars().take(80).collect();
    }
    content
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(80)
        .collect()
}

pub(crate) fn acp_tool_step_body(content: &str, locations: &str) -> String {
    let mut parts = Vec::new();
    if !locations.trim().is_empty() {
        parts.push(locations.trim().to_string());
    }
    if !content.trim().is_empty() && !acp_tool_is_terminal_stub(content) {
        parts.push(content.trim().to_string());
    }
    parts.join("\n")
}

/// Right-pane "Runs" tab: the active conversation's background Runs and file
/// transfers, so a long session can be checked without scrolling the transcript.
/// Cards are the conversation `RunMonitorCard` in embedded mode: no dismiss
/// button, and transcript dismissals never hide a row here.
#[component]
pub(crate) fn SessionRunsPane(
    runs: RwSignal<Vec<RunSummary>>,
    clock: ReadSignal<i64>,
    active_session: RwSignal<Option<String>>,
    dismissed_runs: RwSignal<HashSet<String>>,
    locale: RwSignal<Locale>,
) -> impl IntoView {
    let run_refresh_health = use_context::<RunRefreshHealth>();
    let groups = create_memo(move |_| {
        let Some(frame_id) = active_session.get() else {
            return SessionRunGroups::default();
        };
        runs.with(|records| session_run_groups(records, &frame_id))
    });
    // Keyed by id only: a poll that changes a run's output must update the
    // mounted card, not remount it (and reset its output scroll).
    let active_ids = create_memo(move |_| {
        groups.with(|groups| {
            groups
                .active
                .iter()
                .map(|run| run.id.clone())
                .collect::<Vec<_>>()
        })
    });
    let completed_ids = create_memo(move |_| {
        groups.with(|groups| {
            groups
                .completed
                .iter()
                .map(|run| run.id.clone())
                .collect::<Vec<_>>()
        })
    });
    let completed_open = create_rw_signal(false);
    // Reopening the tab for another conversation must not inherit a group
    // state that was expanded for the previous one.
    create_effect(move |_| {
        let _ = active_session.get();
        completed_open.set(false);
    });
    let has_runs = create_memo(move |_| {
        !(active_ids.with(Vec::is_empty) && completed_ids.with(Vec::is_empty))
    });
    let card = move |id: String| {
        view! {
            <RunMonitorCard
                run_id=id
                runs=runs
                clock=clock
                tool_ok=None
                tool_output=String::new()
                dismissed_runs=dismissed_runs
                embedded=true
            />
        }
    };
    view! {
        {move || if !has_runs.get() {
            view! {
                <div class="rp-empty" data-testid="session-runs-empty">
                    <span class="rp-empty-icon"></span>
                    <div class="rp-empty-title">{move || t(locale.get(), "right.no_runs.title")}</div>
                    <p>{move || t(locale.get(), "right.no_runs.body")}</p>
                </div>
            }
            .into_view()
        } else {
            view! {
                <div class="rp-runs" data-testid="session-runs-pane">
                    <section class="control-section rp-runs-group" data-testid="session-runs-active">
                        <div class="control-section-head">
                            <span>{move || t(locale.get(), "right.runs_active")}</span>
                            <div class="control-head-actions">
                                <span class="control-count" data-testid="session-runs-active-count">
                                    {move || active_ids.with(Vec::len).to_string()}
                                </span>
                                <button type="button" class="icon-btn control-refresh"
                                    title=move || t(locale.get(), "runs.refresh")
                                    aria-label=move || t(locale.get(), "runs.refresh")
                                    on:click=move |_| refresh_runs(runs, locale, run_refresh_health)
                                >{compose_icon("sync")}</button>
                            </div>
                        </div>
                        {move || active_ids.with(Vec::is_empty).then(|| view! {
                            <div class="control-empty">{t(locale.get(), "right.runs_active_empty")}</div>
                        })}
                        <For each=move || active_ids.get() key=|id| id.clone() children=card />
                    </section>
                    {move || (!completed_ids.with(Vec::is_empty)).then(|| view! {
                        <section class="control-section rp-runs-group" data-testid="session-runs-completed">
                            <button type="button" class="control-section-head rp-runs-toggle"
                                aria-expanded=move || completed_open.get().to_string()
                                on:click=move |_| completed_open.update(|open| *open = !*open)>
                                <span class="rp-runs-toggle-label">
                                    {move || compose_icon(if completed_open.get() { "chevron-down" } else { "chevron-right" })}
                                    <span>{move || tf(
                                        locale.get(),
                                        "right.runs_completed",
                                        &[("n", &completed_ids.with(Vec::len).to_string())],
                                    )}</span>
                                </span>
                            </button>
                            <Show when=move || completed_open.get()>
                                <For each=move || completed_ids.get() key=|id| id.clone() children=card />
                            </Show>
                        </section>
                    })}
                </div>
            }
            .into_view()
        }}
    }
}

#[component]
pub(crate) fn ProvenancePane(
    items: RwSignal<Vec<ChatItem>>,
    rows: Memo<Vec<(usize, u64)>>,
) -> impl IntoView {
    let locale = use_locale();
    let expanded = create_rw_signal::<HashMap<usize, bool>>(HashMap::new());
    let has_rows = create_memo(move |_| rows.with(|rows| !rows.is_empty()));
    view! {
        {move || if !has_rows.get() {
            view! {
                <div class="rp-empty">
                    <span class="rp-empty-icon"></span>
                    <div class="rp-empty-title">{move || t(locale.get(), "right.no_tools.title")}</div>
                    <p>{move || t(locale.get(), "right.no_tools.body")}</p>
                </div>
            }
            .into_view()
        } else {
            view! {
                <div class="prov-list">
                    <For
                        each=move || rows.get()
                        key=|(index, fingerprint)| (*index, *fingerprint)
                        children=move |(index, _)| {
                            let (name, ok, has_input, has_output) = items.with_untracked(|items| {
                                match items.get(index) {
                                    Some(ChatItem::Tool { name, ok, input, output, .. }) => {
                                        (name.clone(), *ok, !input.is_empty(), !output.is_empty())
                                    }
                                    _ => (String::new(), None, false, false),
                                }
                            });
                            let automatic = ok != Some(true);
                            let row_open = create_memo(move |_| {
                                expanded.with(|rows| rows.get(&index).copied().unwrap_or(automatic))
                            });
                            view! {
                                <details class="prov-item" data-provenance-index=index.to_string()
                                    open=move || row_open.get()>
                                    <summary class="prov-head" aria-expanded=move || row_open.get().to_string()
                                        on:click=move |event| {
                                            event.prevent_default();
                                            expanded.update(|rows| {
                                                rows.insert(index, !row_open.get_untracked());
                                            });
                                        }>
                                        <span class="prov-name">{name}</span>
                                        {match ok {
                                            Some(true) => view! { <span class="ok">{crate::app_support::compose_icon("check")}</span> }.into_view(),
                                            Some(false) => view! { <span class="fail">{crate::app_support::compose_icon("close")}</span> }.into_view(),
                                            None => view! { <span class="run">"…"</span> }.into_view(),
                                        }}
                                    </summary>
                                    {move || row_open.get().then(|| {
                                        let (input, output) = items.with_untracked(|items| {
                                            match items.get(index) {
                                                Some(ChatItem::Tool { input, output, .. }) => {
                                                    (input.clone(), output.clone())
                                                }
                                                _ => (String::new(), String::new()),
                                            }
                                        });
                                        view! {
                                            <div class="prov-detail">
                                                {has_input.then(|| view! {
                                                    <div class="prov-label">{move || t(locale.get(), "right.input")}</div>
                                                    <pre class="prov-body">{input}</pre>
                                                })}
                                                {has_output.then(|| view! {
                                                    <div class="prov-label">{move || t(locale.get(), "right.output")}</div>
                                                    <pre class="prov-body">{output}</pre>
                                                })}
                                            </div>
                                        }
                                    })}
                                </details>
                            }
                        }
                    />
                </div>
            }
            .into_view()
        }}
    }
}

fn run_monitor_meta(
    locale: Locale,
    context_id: &str,
    kind: &str,
    started: i64,
    ended_at: Option<i64>,
    active: bool,
    last_heartbeat: Option<i64>,
    timeout_secs: Option<i64>,
    now: i64,
) -> String {
    let ended = ended_at.unwrap_or(now);
    let elapsed_value = transfer_duration(ended.saturating_sub(started) as u64);
    let elapsed = tf(locale, "runs.elapsed", &[("time", &elapsed_value)]);
    let mut meta = format!("{context_id} · {kind} · {elapsed}");
    if active {
        if let Some(last_heartbeat) = last_heartbeat {
            let age = transfer_duration(now.saturating_sub(last_heartbeat) as u64);
            meta.push_str(" · ");
            meta.push_str(&tf(locale, "runs.heartbeat", &[("time", &age)]));
        }
        if let Some(limit) = timeout_secs.filter(|seconds| *seconds > 0) {
            let limit = transfer_duration(limit as u64);
            meta.push_str(" · ");
            meta.push_str(&tf(locale, "runs.timeout", &[("time", &limit)]));
        }
    }
    meta
}

#[component]
pub(crate) fn RunMonitorCard(
    run_id: String,
    runs: RwSignal<Vec<RunSummary>>,
    clock: ReadSignal<i64>,
    tool_ok: Option<bool>,
    tool_output: String,
    dismissed_runs: RwSignal<HashSet<String>>,
    #[prop(optional)] embedded: bool,
) -> impl IntoView {
    let locale = use_locale();
    let completed_cards = use_context::<CompletedRunCards>();
    let fallback = serde_json::from_str::<RunRecord>(&tool_output).ok();
    let monitor_query_failed =
        tool_ok == Some(false) && fallback.is_none() && !tool_output.trim().is_empty();
    let detail = create_rw_signal(fallback.clone());
    let detail_error = create_rw_signal(None::<String>);
    let detail_retry_at = create_rw_signal(None::<i64>);
    let run_refresh_health = use_context::<RunRefreshHealth>();
    let refresh_warning = move || {
        run_refresh_health
            .and_then(|health| run_refresh_warning(&health.0.get(), clock.get(), locale.get()))
    };
    let lookup_id = run_id.clone();
    let selected_id = run_id.clone();
    let fallback_for_selection = fallback.as_ref().map(RunSummary::from);
    // Polls touch the shared run vector, but this memo only publishes when this
    // card's record changes. Unrelated run updates therefore leave its DOM and
    // disclosure state alone.
    let listed_run = create_memo(move |_| {
        runs.with(|records| {
            records
                .iter()
                .find(|record| record.id == selected_id)
                .cloned()
        })
    });
    let selected_run =
        create_memo(move |_| listed_run.get().or_else(|| fallback_for_selection.clone()));
    // A transcript card draws nothing once it is dismissed or its completed
    // Run is shown by the row that submitted it.
    let hidden_id = run_id.clone();
    let hidden = move || {
        !embedded
            && (dismissed_runs.with(|ids| ids.contains(&hidden_id))
                || completed_cards.is_some_and(|context| {
                    context
                        .owners
                        .with(|owners| owners.contains_key(&hidden_id))
                }))
    };
    let detail_epoch = Rc::new(Cell::new(0_u64));
    let detail_pending = Rc::new(Cell::new(false));
    let last_requested_summary = Rc::new(RefCell::new(None::<RunSummary>));
    on_cleanup({
        let detail_epoch = Rc::clone(&detail_epoch);
        move || detail_epoch.set(detail_epoch.get().wrapping_add(1))
    });
    create_effect({
        let detail_epoch = Rc::clone(&detail_epoch);
        let detail_pending = Rc::clone(&detail_pending);
        let last_requested_summary = Rc::clone(&last_requested_summary);
        move |_| {
            // Every card used to read its Run when it mounted, so opening a
            // conversation with thirty finished Runs sent thirty reads, most
            // of them for cards that draw nothing. A card now reads only when
            // it is shown and the run list reports something the record it
            // holds (from the tool result, or an earlier read) does not have.
            if hidden() {
                return;
            }
            // Until the list has this Run there is nothing newer to ask for.
            let Some(summary) = listed_run.get() else {
                return;
            };
            let retry_due = detail_retry_at
                .get()
                .is_some_and(|retry_at| clock.get() >= retry_at);
            let summary_changed = last_requested_summary.borrow().as_ref() != Some(&summary);
            if detail_pending.get() || (!summary_changed && !retry_due) {
                return;
            }
            if !retry_due
                && detail.with_untracked(|held| {
                    held.as_ref()
                        .is_some_and(|record| run_record_matches_summary(record, &summary))
                })
            {
                *last_requested_summary.borrow_mut() = Some(summary);
                return;
            }
            detail_pending.set(true);
            *last_requested_summary.borrow_mut() = Some(summary.clone());
            let epoch = detail_epoch.get().wrapping_add(1);
            detail_epoch.set(epoch);
            let detail_epoch = Rc::clone(&detail_epoch);
            let detail_pending = Rc::clone(&detail_pending);
            spawn_local(async move {
                let args = to_value(&serde_json::json!({ "runId": &summary.id })).unwrap();
                let result = invoke_checked("get_run_detail", args)
                    .await
                    .map_err(js_error_text)
                    .and_then(|value| {
                        serde_wasm_bindgen::from_value::<RunRecord>(value)
                            .map_err(|error| error.to_string())
                    });
                if detail_epoch.get() != epoch {
                    return;
                }
                detail_pending.set(false);
                let record = match result {
                    Ok(record) => record,
                    Err(error) => {
                        detail_error.try_update(|value| *value = Some(error));
                        detail_retry_at.try_update(|value| {
                            *value = Some(js_sys::Date::now() as i64 / 1000 + 5);
                        });
                        return;
                    }
                };
                detail_error.try_update(|value| *value = None);
                detail_retry_at.try_update(|value| *value = None);
                if selected_run.get_untracked().as_ref() != Some(&summary) {
                    return;
                }
                // A Run may settle between the summary poll and this detail
                // read. Wait for the next summary instead of briefly rendering
                // a newer lifecycle inside an older card and remounting it on
                // the following poll.
                let same_lifecycle = record.status == summary.status
                    && record.ended_at == summary.ended_at
                    && record.exit_code == summary.exit_code;
                let changed = detail.with_untracked(|current| current.as_ref() != Some(&record));
                if same_lifecycle && changed {
                    detail.set(Some(record));
                    schedule_run_output_follow();
                }
            });
        }
    });
    // Outside the card closure on purpose: the run list refresh re-renders the
    // body every few seconds, which would snap a native `<details>` shut while
    // the user is reading it.
    let env_open = create_rw_signal(false);
    // Manual entry point: the review button on the card opens the modal
    // directly, for any card.
    let review_modal = use_context::<crate::overlays::RunReviewModal>().map(|modal| modal.0);
    let side_chat_run = use_context::<SideChatRun>().map(|ask| ask.0);
    // Covers the gap until the next run poll carries `background_requested_at`,
    // and cards drawn from a tool result whose Run is not in the polled list.
    let moved_to_background = create_rw_signal(false);
    let background_pending = create_rw_signal(false);
    let background_error = create_rw_signal(None::<String>);
    view! {
        {move || {
            if !embedded
                && (dismissed_runs.with(|ids| ids.contains(&run_id))
                    || completed_cards.is_some_and(|context| {
                        context.owners.with(|owners| owners.contains_key(&run_id))
                    }))
            {
                return view! {}.into_view();
            }
            let run = selected_run.get();
            let Some(run) = run else {
                let failed = tool_ok == Some(false);
                // A failed status lookup does not establish that the Run failed.
                let status = "unknown";
                let status_class = format!("run-status {status}");
                let detail = if failed && !tool_output.trim().is_empty() {
                    tool_output.clone()
                } else {
                    t(locale.get(), "runs.waiting_record").to_string()
                };
                return view! {
                    <article class="run-monitor-card" data-testid="run-monitor-card" data-run-id=run_id.clone()>
                        <div class="run-monitor-head">
                            <span class="run-monitor-icon"><span class="run-dot"></span></span>
                            <div class="run-monitor-title">
                                <strong>{t(locale.get(), "runs.monitoring")}</strong>
                                <code>{run_id.clone()}</code>
                            </div>
                            <span class=status_class>{run_status_label(locale.get(), status)}</span>
                        </div>
                        <div class="run-monitor-empty">{detail}</div>
                        {move || refresh_warning().map(|warning| view! {
                            <div class="context-error" data-testid="run-monitor-refresh-error">{warning}</div>
                        })}
                    </article>
                }.into_view();
            };
            let title = run_title(&run);
            let ask_run = (run.id.clone(), title.clone());
            let status = run.status.clone();
            let status_class = format!("run-status {status}");
            let active = matches!(status.as_str(), "submitted" | "running" | "cancelling");
            let dismissible = matches!(
                status.as_str(),
                "succeeded" | "failed" | "cancelled" | "timed_out" | "lost"
            );
            let cancellable = matches!(status.as_str(), "submitted" | "running" | "cancelling");
            let backgrounded = run.background_requested_at.is_some() || moved_to_background.get();
            // Ends a turn waiting on the Run; its conversation is told when it ends.
            let can_background = active && !backgrounded && run.frame_id.is_some();
            let force_cancel = status == "cancelling";
            let cancel_label = if force_cancel {
                t(locale.get(), "runs.force_cancel")
            } else {
                t(locale.get(), "runs.cancel")
            };
            let started = run.started_at.unwrap_or(run.created_at);
            let meta_context = run.context_id.clone();
            let meta_kind = run.kind.clone();
            let ended_at = run.ended_at;
            let last_heartbeat = run.last_polled_at;
            let heartbeat_id = run.id.clone();
            let timeout_secs = run.timeout_secs;
            let settled_now = js_sys::Date::now() as i64 / 1000;
            let progress = run_progress(&run);
            let detail = detail.get();
            let output = detail.as_ref().map(run_output_preview).unwrap_or_default();
            let command = detail
                .as_ref()
                .and_then(|record| record.command.clone())
                .filter(|value| !value.trim().is_empty());
            let remote_workdir = detail
                .as_ref()
                .and_then(|record| record.remote_workdir.clone())
                .or_else(|| run.remote_workdir.clone());
            let poll_error = run.last_poll_error.clone().filter(|value| !value.trim().is_empty());
            // ponytail: flat `key: value` rows only — nested `config`/`capabilities`
            // render as compact JSON, not a tree. Unparseable or empty snapshots
            // (old rows, transfer runs) yield no pairs, so the block disappears.
            let env_pairs = detail
                .as_ref()
                .map(|record| research::metadata_pairs(&record.env_snapshot_json))
                .unwrap_or_default();
            let cancel_id = run.id.clone();
            let output_id = run.id.clone();
            view! {
                <article class="run-monitor-card" data-testid="run-monitor-card" data-run-id=run.id.clone()>
                    <div class="run-monitor-head">
                        <span class="run-monitor-icon">{
                            if active {
                                view! { <span class="run-dot"></span> }.into_view()
                            } else if status == "succeeded" {
                                view! { <span class="run-monitor-done">{crate::app_support::compose_icon("check")}</span> }.into_view()
                            } else {
                                view! { <span class="run-monitor-failed">{crate::app_support::compose_icon("circle-alert")}</span> }.into_view()
                            }
                        }</span>
                        <div class="run-monitor-title">
                            <strong>{title}</strong>
                            <code>{lookup_id.clone()}</code>
                        </div>
                        {if force_cancel {
                            let run_id = cancel_id.clone();
                            let label = run_status_label(locale.get(), &status);
                            let tip = cancel_label.clone();
                            view! {
                                <button type="button" class=status_class
                                    title=tip.clone()
                                    aria-label=tip
                                    on:click=move |_| {
                                        let run_id = run_id.clone();
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({ "runId": run_id })).unwrap();
                                            let _ = invoke("cancel_run", arg).await;
                                        });
                                    }
                                >{label}</button>
                            }.into_view()
                        } else {
                            view! {
                                <span class=status_class>{run_status_label(locale.get(), &status)}</span>
                            }.into_view()
                        }}
                        {side_chat_run.map(|ask| {
                            let tip = t(locale.get(), "runs.ask_side_chat");
                            view! {
                                <button type="button" class="icon-btn run-monitor-ask"
                                    data-testid="run-monitor-ask"
                                    title=tip.clone()
                                    aria-label=tip
                                    on:click=move |_| ask.call(ask_run.clone())
                                >{compose_icon("chat")}</button>
                            }
                        })}
                        {can_background.then(|| {
                            let run_id = cancel_id.clone();
                            let tip = t(locale.get(), "runs.background");
                            view! {
                                <button type="button" class="icon-btn run-monitor-background"
                                    data-testid="run-monitor-background"
                                    title=tip.clone()
                                    aria-label=tip
                                    disabled=move || background_pending.get()
                                    on:click=move |_| {
                                        let run_id = run_id.clone();
                                        background_pending.set(true);
                                        background_error.set(None);
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({ "runId": &run_id })).unwrap();
                                            match invoke_checked("background_run", arg).await {
                                                Ok(_) => {
                                                    moved_to_background.try_set(true);
                                                }
                                                Err(error) => {
                                                    background_error.try_set(Some(js_error_text(error)));
                                                }
                                            }
                                            background_pending.try_set(false);
                                        });
                                    }>{compose_icon("bell")}</button>
                            }
                        })}
                        {cancellable.then(|| {
                            let run_id = cancel_id.clone();
                            let tip = cancel_label.clone();
                            view! {
                                <button type="button" class="icon-btn run-monitor-cancel"
                                    title=tip.clone()
                                    aria-label=tip
                                    on:click=move |_| {
                                        let run_id = run_id.clone();
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({ "runId": run_id })).unwrap();
                                            let _ = invoke("cancel_run", arg).await;
                                        });
                                    }>{compose_icon("close")}</button>
                            }
                        })}
                        {(dismissible && run.kind == "ssh_direct" && run.cleaned_at.is_none())
                            .then(|| review_modal.map(|review_modal| {
                                let review_id = run.id.clone();
                                let tip = t(locale.get(), "run_review.open");
                                view! {
                                    <button type="button" class="icon-btn run-monitor-review"
                                        data-testid="run-monitor-review"
                                        title=tip.clone()
                                        aria-label=tip
                                        on:click=move |_| review_modal.set(Some(review_id.clone()))
                                    >{compose_icon("folder")}</button>
                                }
                            }))}
                        {(dismissible && !embedded).then(|| {
                            let tip = t(locale.get(), "runs.dismiss");
                            let dismiss_id = run.id.clone();
                            view! {
                                <button type="button" class="icon-btn run-monitor-dismiss"
                                    title=tip.clone()
                                    aria-label=tip
                                    on:click=move |_| dismissed_runs.update(|ids| {
                                        ids.insert(dismiss_id.clone());
                                    })
                                >{compose_icon("close")}</button>
                            }
                        })}
                    </div>
                    <div class="run-monitor-meta">{move || {
                        let now = if active { clock.get() } else { settled_now };
                        // Heartbeat-only polls land in `runs` untracked (see
                        // `refresh_runs`); this closure already re-runs on
                        // every clock tick, so the freshest value is read here.
                        let last_heartbeat = runs
                            .with_untracked(|records| {
                                records
                                    .iter()
                                    .find(|record| record.id == heartbeat_id)
                                    .and_then(|record| record.last_polled_at)
                            })
                            .or(last_heartbeat);
                        run_monitor_meta(
                            locale.get(),
                            &meta_context,
                            &meta_kind,
                            started,
                            ended_at,
                            active,
                            last_heartbeat,
                            timeout_secs,
                            now,
                        )
                    }}</div>
                    {(active && backgrounded).then(|| view! {
                        <div class="run-monitor-background-note" data-testid="run-monitor-backgrounded">
                            {compose_icon("bell")}
                            <span>{t(locale.get(), "runs.backgrounded")}</span>
                        </div>
                    })}
                    {progress.map(|progress| run_progress_meter(progress, locale.get()))}
                    {command.map(|command| view! { <div class="run-monitor-command">{command}</div> })}
                    {remote_workdir.map(|workdir| view! {
                        <div class="run-monitor-remote">
                            <span>{t(locale.get(), "runs.remote_workdir")}</span>
                            <code>{workdir}</code>
                        </div>
                    })}
                    {(!output.is_empty()).then(|| view! {
                        <div class="run-monitor-output">
                            <span>{t(locale.get(), "runs.output")}</span>
                            <pre data-run-output-for=output_id.clone()>{output}</pre>
                        </div>
                    })}
                    {(!env_pairs.is_empty()).then(|| view! {
                        <details class="run-monitor-env" data-testid="run-monitor-env"
                            open=env_open.get()>
                            <summary on:click=move |event| {
                                event.prevent_default();
                                env_open.update(|open| *open = !*open);
                            }>{t(locale.get(), "runs.environment")}</summary>
                            <dl>
                                {env_pairs.into_iter().map(|(key, value)| view! {
                                    <dt>{key}</dt>
                                    <dd>{value}</dd>
                                }).collect_view()}
                            </dl>
                        </details>
                    })}
                    {poll_error.map(|error| view! { <div class="context-error">{error}</div> })}
                    {monitor_query_failed.then(|| view! {
                        <div class="context-error" data-testid="run-monitor-tool-error">
                            {tf(locale.get(), "runs.monitor_failed", &[("error", &tool_output)])}
                        </div>
                    })}
                    {move || active.then(refresh_warning).flatten().map(|warning| view! {
                        <div class="context-error" data-testid="run-monitor-refresh-error">{warning}</div>
                    })}
                    {move || detail_error.get().map(|error| view! {
                        <div class="context-error" data-testid="run-monitor-detail-error">
                            {tf(locale.get(), "runs.detail_failed", &[("error", &error)])}
                        </div>
                    })}
                    {move || background_error.get().map(|error| view! {
                        <div class="context-error" data-testid="run-monitor-background-error">
                            {tf(locale.get(), "runs.background_failed", &[("error", &error)])}
                        </div>
                    })}
                </article>
            }.into_view()
        }}
    }
}

pub(crate) fn render_item(
    ui_index: usize,
    item: &ChatItem,
    timestamp: Option<i64>,
    artifacts: Memo<Vec<Artifact>>,
    on_artifact: Callback<usize>,
    on_file: Callback<ModalArtifact>,
    runs: RwSignal<Vec<RunSummary>>,
    run_clock: ReadSignal<i64>,
    busy: ReadSignal<bool>,
    compact_assistant: bool,
    can_modify: bool,
    can_branch: Signal<bool>,
    can_excerpt: Signal<bool>,
    excerpt_start: Signal<Option<usize>>,
    show_actions: Signal<bool>,
    read_only: Signal<bool>,
    can_undo: Signal<bool>,
    show_explore: Signal<bool>,
    can_explore: Signal<bool>,
    on_edit: impl Fn(usize) + Clone + 'static,
    on_branch: impl Fn(usize) + Clone + 'static,
    on_excerpt: Callback<usize>,
    on_undo: Callback<usize>,
    explore_turn_index: usize,
    on_explore: Callback<usize>,
    session_id: String,
    on_memory: Callback<(String, usize)>,
    on_review: Callback<String>,
    on_approval: Callback<(String, bool, Option<String>, String)>,
    on_resume: Callback<usize>,
    disclosure_state: RwSignal<HashMap<String, bool>>,
    plan_mode_active: Signal<bool>,
    plan_compat: Signal<bool>,
    on_plan_decision: Callback<PlanDecision>,
    on_question_answer: Callback<(usize, Option<String>, String)>,
    on_review_jump: Callback<usize>,
    dismissed_runs: RwSignal<HashSet<String>>,
    on_branch_merge: Callback<(String, String)>,
) -> impl IntoView {
    let locale = use_locale();
    match item {
        ChatItem::User(s) => view! {
            <UserMessage
                text=s.clone()
                timestamp=timestamp
                ui_index=ui_index
                busy=busy
                can_modify=can_modify
                can_branch=can_branch
                can_excerpt=can_excerpt
                excerpt_start=excerpt_start
                on_copy=Callback::new(copy_text)
                on_edit=Callback::new(on_edit)
                on_branch=Callback::new(on_branch)
                on_excerpt=on_excerpt
                on_file=on_file
            />
        }
        .into_view(),
        ChatItem::QueuedUser { .. } => view! {}.into_view(),
        item if item.is_context_tombstone() => render_context_tombstone(item, locale),
        ChatItem::Assistant { text, .. } if text.trim().is_empty() => view! {}.into_view(),
        ChatItem::Assistant { text, .. } if text.starts_with("Error: ") => {
            let msg = text
                .strip_prefix("Error: ")
                .unwrap_or(text.as_str())
                .to_string();
            let copy = msg.clone();
            let hint_src = msg.clone();
            let summary_src = msg.clone();
            let can_resume = can_modify && !msg.starts_with(crate::dto::ACP_TURN_ERROR_PREFIX);
            // Resuming after a failed model request re-sends that request.
            let resume_key = if i18n::is_model_request_error(&msg) {
                "chat.retry"
            } else {
                "chat.resume"
            };
            // A classified failure leads with its plain-language summary and
            // folds the raw transport error into Details; an unclassified one
            // has nothing better to show than the raw text.
            let has_summary = i18n::api_error_summary(locale.get_untracked(), &msg).is_some();
            let settings_section = i18n::api_error_settings_section(&msg);
            let open_settings = use_context::<OpenErrorSettings>();
            let raw = msg.clone();
            view! {
                <div class="finding err">
                    <div class="finding-head">
                        <div class="finding-summary">
                        <span class="finding-tag">{compose_icon("circle-alert")}{move || t(locale.get(), "chat.error")}</span>
                        <span class="finding-title">{move || {
                            i18n::api_error_summary(locale.get(), &summary_src)
                                .unwrap_or_else(|| summary_src.clone())
                        }}</span>
                        </div>
                        <div class="finding-actions">
                        {can_resume.then(|| view! {
                            <button type="button" class="tool-btn"
                                data-testid="error-resume"
                                disabled=move || busy.get()
                                on:click=move |_| on_resume.call(ui_index)>
                                {move || t(locale.get(), resume_key)}
                            </button>
                        })}
                        <button type="button" class="tool-btn card-copy"
                            title=move || t(locale.get(), "ctx.copy_message")
                            on:click=move |_| copy_text(copy.clone())>
                            {move || t(locale.get(), "msg.copy")}
                        </button>
                        </div>
                    </div>
                    {move || i18n::api_error_hint(locale.get(), &hint_src).map(|hint| view! {
                        <div class="finding-body">{hint}</div>
                    })}
                    {settings_section.zip(open_settings).map(|(section, open)| view! {
                        <div class="finding-links">
                            <button type="button" class="link-inline" data-testid="error-open-settings"
                                data-section=section
                                on:click=move |_| open.0.call(section.to_string())>
                                {compose_icon("gear")}
                                {move || t(locale.get(), if section == "network" {
                                    "chat.open_network_settings"
                                } else {
                                    "chat.open_model_settings"
                                })}
                            </button>
                        </div>
                    })}
                    {has_summary.then(|| view! {
                        <details class="finding-raw" data-testid="error-details">
                            <summary>{move || t(locale.get(), "chat.error_details")}</summary>
                            <pre>{raw}</pre>
                        </details>
                    })}
                </div>
            }.into_view()
        }
        ChatItem::Assistant { text, .. } if compact_assistant => {
            let html = enrich_app_markdown(md_to_html(text), &[], &[], locale.get());
            view! {
                <div class="assistant-wrap">
                    <div class="body md compact-markdown"
                        inner_html=html
                        on:click=move |ev: web_sys::MouseEvent| {
                            handle_md_click(&ev, &[], &[], &on_artifact, &on_file)
                        }
                    ></div>
                </div>
            }
            .into_view()
        }
        ChatItem::Assistant {
            text,
            model,
            resources,
        } => view! {
            <AssistantMessage
                text=text.clone()
                model=model.clone()
                timestamp=timestamp
                resources=resources.clone()
                artifacts=artifacts
                source_item=ui_index
                on_artifact=on_artifact
                on_file=on_file
                on_copy=Callback::new(copy_text)
                on_memory=Callback::new({
                    let session_id = session_id.clone();
                    move |_| on_memory.call((session_id.clone(), explore_turn_index))
                })
                on_review=Callback::new({
                    let session_id = session_id.clone();
                    move |_| on_review.call(session_id.clone())
                })
                on_risk=Callback::new({
                    let session_id = session_id.clone();
                    let risk_run = use_context::<RiskRun>();
                    move |_| {
                        if let Some(risk) = risk_run {
                            risk.run.call((session_id.clone(), Some(explore_turn_index)));
                        }
                    }
                })
                risk_busy=Signal::derive({
                    let risk_run = use_context::<RiskRun>();
                    move || {
                        risk_run.is_some_and(|risk| {
                            risk.running.with(|ids| ids.contains(&session_id))
                        })
                    }
                })
                busy=busy
                on_branch=Callback::new(on_branch)
                can_branch=can_branch
                show_actions=show_actions
                read_only=read_only
                can_undo=can_undo
                on_undo=on_undo
                show_explore=show_explore
                can_explore=can_explore
                explore_turn_index=explore_turn_index
                on_explore=on_explore
            />
        }
        .into_view(),
        ChatItem::BranchMerge {
            text, branch_title, ..
        } => {
            let open_text = text.clone();
            let title = if branch_title.trim().is_empty() {
                t(locale.get(), "branch.merged_result")
            } else {
                branch_title.clone()
            };
            view! {
                <button type="button" class="branch-merge-card" data-testid="branch-merge-card"
                    on:click=move |_| on_branch_merge.call((title.clone(), open_text.clone()))>
                    <span class="branch-merge-card-icon" aria-hidden="true">{compose_icon("branch")}</span>
                    <span class="branch-merge-card-copy">
                        <strong>{t(locale.get(), "branch.merged_result")}</strong>
                        <span>{branch_title.clone()}</span>
                    </span>
                    <span class="branch-merge-card-open">{compose_icon("chevron-right")}</span>
                </button>
            }.into_view()
        }
        // Legacy persisted context rows are intentionally inert. Current MCP
        // App context is rendered as a removable composer attachment instead
        // of being embedded in the conversation transcript.
        ChatItem::AppContextNotice(_) => view! {}.into_view(),
        ChatItem::System(text) => {
            let body = text.clone();
            view! {
                <details class="context-system-row" data-testid="context-system-row">
                    <summary>{move || t(locale.get(), "chat.context_system")}</summary>
                    <pre class="context-system-body">{body}</pre>
                </details>
            }
            .into_view()
        }
        ChatItem::Checkpoint(text) => {
            let html = md_to_html(text);
            view! {
                <div class="context-checkpoint-row" data-testid="context-checkpoint-row">
                    <div class="context-checkpoint-label">{move || t(locale.get(), "chat.compaction_checkpoint")}</div>
                    <div class="body md" inner_html=html></div>
                </div>
            }
            .into_view()
        }
        ChatItem::Tool { name, .. } if name == "attempt_completion" => view! {}.into_view(),
        ChatItem::Tool {
            name,
            input,
            output,
            ok,
            duration_ms,
            ..
        } if name == "update_plan" => render_execution_plan(
            input,
            output,
            *ok,
            *duration_ms,
            format!("{session_id}:execution-plan:{ui_index}"),
            disclosure_state,
        ),
        ChatItem::FileChanged(_) => view! {}.into_view(),
        ChatItem::Tool {
            name,
            ok,
            input,
            output,
            ..
        } if is_run_monitor_tool(name) => view! {
            <RunMonitorCard
                run_id=input.trim().to_string()
                runs=runs
                clock=run_clock
                tool_ok=*ok
                tool_output=output.clone()
                dismissed_runs=dismissed_runs
            />
        }
        .into_view(),
        ChatItem::Tool {
            name,
            ok,
            input,
            output,
            ..
        } if is_image_generation_tool(name) => view! {
            <ImageGenerationCard
                path=input.trim().to_string()
                ok=*ok
                output=output.clone()
                on_file=on_file
            />
        }
        .into_view(),
        ChatItem::Tool {
            name,
            ok,
            input,
            output,
            ..
        } if is_video_generation_tool(name) => view! {
            <VideoGenerationCard
                path=input.trim().to_string()
                ok=*ok
                output=output.clone()
            />
        }
        .into_view(),
        ChatItem::Reasoning(s) => {
            // The chat row is fingerprint-keyed, so every streaming delta
            // rebuilds it and a plain `<details>` would snap shut mid-stream.
            // Keep the open state in the shared disclosure map, like the step
            // group does, and drive `open` from it.
            let open_id = format!("{session_id}:reasoning:{ui_index}");
            let toggle_id = open_id.clone();
            view! {
                <details class="rz"
                    open=move || disclosure_open(disclosure_state, &open_id, false)>
                    <summary on:click=move |event| {
                        event.prevent_default();
                        toggle_disclosure(disclosure_state, &toggle_id, false);
                    }>{move || reasoning_summary(locale.get(), false)}</summary>
                    <div class="body">{s.clone()}</div>
                </details>
            }
            .into_view()
        }
        ChatItem::Tool {
            name,
            ok,
            input,
            output,
            ..
        } => view! {
            <ToolBlock name=name.clone() ok=*ok input=input.clone() output=output.clone() />
        }
        .into_view(),
        ChatItem::Usage { .. } | ChatItem::Compaction { .. } => {
            render_process_metadata(item, locale)
        }
        ChatItem::AcpTool {
            title,
            status,
            content,
            locations,
            ..
        } => view! {
            <article class="tool-card" data-testid="acp-tool" data-status=status.clone()>
                <header><strong>{title.clone()}</strong><span>{status.clone()}</span></header>
                {(!content.is_empty()).then(|| view! { <pre>{content.clone()}</pre> })}
                {(!locations.is_empty()).then(|| view! { <pre>{locations.clone()}</pre> })}
            </article>
        }
        .into_view(),
        ChatItem::ApprovalPending {
            tool,
            preview,
            message,
        } => view! {
            <ApprovalCard tool=tool.clone() preview=preview.clone() message=message.clone()
                session_id=session_id.clone() on_decide=on_approval
                on_artifact=on_artifact.clone() on_file=on_file.clone() />
        }
        .into_view(),
        ChatItem::AcpPermission {
            request_id,
            tool,
            options,
        } => {
            let request_id = request_id.clone();
            view! {
                <article class="approval-card" data-testid="acp-permission-card">
                    <header><strong>{tool.clone()}</strong><span>"ACP permission"</span></header>
                    <footer class="approval-actions">
                        {options.clone().into_iter().map(|option| {
                            let request_id = request_id.clone();
                            let option_id = option.id.clone();
                            let class = if option.kind.starts_with("allow") { "primary" } else { "" };
                            view! {
                                <button type="button" class=class on:click=move |_| {
                                    let request_id = request_id.clone();
                                    let option_id = option_id.clone();
                                    spawn_local(async move {
                                        let args = to_value(&serde_json::json!({ "requestId": request_id, "optionId": option_id })).unwrap();
                                        let _ = invoke_checked("respond_acp_permission", args).await;
                                    });
                                }>{option.name}</button>
                            }
                        }).collect_view()}
                    </footer>
                </article>
            }.into_view()
        }
        ChatItem::ReviewTransition { phase, model } => {
            let (icon, message_key, data_phase) = match phase {
                ReviewTransitionPhase::Reviewing => {
                    ("review", "review.transition_to_reviewer", "reviewing")
                }
                ReviewTransitionPhase::Correcting => {
                    ("undo", "review.transition_to_agent", "correcting")
                }
                ReviewTransitionPhase::Passed => ("check", "review.transition_passed", "passed"),
            };
            let model = model.clone();
            view! {
                <div class="review-transition" data-phase=data_phase>
                    <span class="review-transition-line"></span>
                    <span class="review-transition-icon">{compose_icon(icon)}</span>
                    <span class="review-transition-text">{move || t(locale.get(), message_key)}</span>
                    {model.map(|model| view! { <span class="review-transition-model">{model}</span> })}
                    <span class="review-transition-line"></span>
                </div>
            }.into_view()
        }
        ChatItem::Plan(plan) => {
            let streaming = plan.state == PlanState::Streaming;
            let entries = plan.entries.clone();
            view! {
                <article class="plan-card" class:streaming=streaming
                    class:compat=move || plan_compat.get() data-testid="plan-card">
                    <header class="plan-card-head">
                        <span class="plan-card-icon">{compose_icon("plan")}</span>
                        <div>
                            <strong>{move || t(locale.get(), "plan.card.title")}</strong>
                            {move || if streaming {
                                Some(view! { <span>{t(locale.get(), "plan.card.streaming")}</span> })
                            } else {
                                plan_mode_active.get().then(|| view! {
                                    <span>{t(locale.get(), "plan.card.ready")}</span>
                                })
                            }}
                        </div>
                        {move || plan_compat.get().then(|| view! {
                            <span class="plan-card-compat" data-testid="plan-compat"
                                title=move || t(locale.get(), "plan.compat_full")>
                                {move || t(locale.get(), "plan.compat")}
                            </span>
                        })}
                    </header>
                    <ul class="plan-card-body" data-testid="plan-entries">
                        {entries.into_iter().map(|entry| {
                            let (status, mark, label) = match entry.status {
                                PlanStatus::Completed => ("completed", "check", "plan.status.completed"),
                                PlanStatus::InProgress => ("in_progress", "play", "plan.status.in_progress"),
                                PlanStatus::Pending => ("pending", "circle", "plan.status.pending"),
                            };
                            let high = entry.priority == PlanPriority::High;
                            let html = enrich_app_markdown(
                                md_to_html(&entry.content),
                                &[],
                                &[],
                                locale.get(),
                            );
                            let entry_artifact = on_artifact.clone();
                            let entry_file = on_file.clone();
                            view! {
                                <li data-status=status>
                                    <span class="plan-entry-mark" role="img"
                                        aria-label=move || t(locale.get(), label)>{(!mark.is_empty()).then(|| compose_icon(mark))}</span>
                                    <div class="plan-entry-text md" inner_html=html
                                        on:click=move |ev: web_sys::MouseEvent| {
                                            handle_md_click(&ev, &[], &[], &entry_artifact, &entry_file)
                                        }></div>
                                    {high.then(|| view! {
                                        <span class="plan-entry-priority" role="img"
                                            aria-label=move || t(locale.get(), "plan.priority_high")>{compose_icon("circle-alert")}</span>
                                    })}
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                    {move || plan_mode_active.get().then(|| view! {
                        <footer class="plan-card-actions">
                            <p class="plan-card-hint" data-testid="plan-revision-hint">
                                {move || t(locale.get(), "plan.modify_hint")}
                            </p>
                            <button type="button" class="primary" data-testid="plan-approve"
                                on:click=move |_| on_plan_decision.call(PlanDecision::Approve)>
                                {move || t(locale.get(), "plan.approve")}
                            </button>
                            <button type="button" data-testid="plan-save-exit"
                                on:click=move |_| on_plan_decision.call(PlanDecision::SaveExit)>
                                {move || t(locale.get(), "plan.save_exit")}
                            </button>
                        </footer>
                    })}
                </article>
            }.into_view()
        }
        ChatItem::Question(question) => {
            let state = question.state;
            let pending = state == QuestionState::Pending;
            let request_id = question.request_id.clone();
            let options = question.options.clone();
            // A question with no options can only be answered freeform.
            let allow_freeform = question.allow_freeform || options.is_empty();
            let freeform = create_rw_signal(String::new());
            let data_state = match state {
                QuestionState::Pending => "pending",
                QuestionState::Answered => "answered",
                QuestionState::Expired => "expired",
            };
            let request_id_keydown = request_id.clone();
            let request_id_click = request_id.clone();
            let question_html =
                enrich_app_markdown(md_to_html(&question.question), &[], &[], locale.get());
            view! {
                <section class="plan-question-card" data-testid="question-card" data-state=data_state>
                    <div class="plan-question-head">
                        <span class="plan-question-icon">{compose_icon("chat")}</span>
                        <strong>{move || t(locale.get(), "plan.question.title")}</strong>
                    </div>
                    <div class="plan-question-text md"
                        inner_html=question_html
                        on:click=move |ev: web_sys::MouseEvent| {
                            handle_md_click(&ev, &[], &[], &on_artifact, &on_file)
                        }
                    ></div>
                    {(pending && !options.is_empty()).then(|| view! {
                        <div class="plan-question-options">{options.into_iter().map(|option| {
                            let request_id = request_id.clone();
                            let answer = if request_id.is_some() || option.description.trim().is_empty() {
                                option.label.clone()
                            } else {
                                format!(
                                    "{}\n\n{}{}",
                                    option.label,
                                    t(locale.get(), "plan.question.description_prefix"),
                                    option.description
                                )
                            };
                            view! {
                                <button type="button"
                                    on:click=move |_| on_question_answer.call((ui_index, request_id.clone(), answer.clone()))>
                                    <strong>{option.label}</strong>
                                    {(!option.description.is_empty()).then(|| view! { <span>{option.description}</span> })}
                                </button>
                            }
                        }).collect_view()}</div>
                    })}
                    {(pending && allow_freeform).then(|| view! {
                        <div class="plan-question-freeform">
                            <input type="text" prop:value=move || freeform.get()
                                placeholder=move || t(locale.get(), "plan.question.placeholder")
                                on:input=move |event| freeform.set(event_target_value(&event))
                                on:keydown=move |event: web_sys::KeyboardEvent| {
                                    if event.key() == "Enter" && !event.shift_key() {
                                        event.prevent_default();
                                        on_question_answer.call((ui_index, request_id_keydown.clone(), freeform.get()));
                                    }
                                } />
                            <button type="button" class="primary" disabled=move || freeform.get().trim().is_empty()
                                on:click=move |_| on_question_answer.call((ui_index, request_id_click.clone(), freeform.get()))>
                                {move || t(locale.get(), "plan.question.send")}
                            </button>
                        </div>
                    })}
                    {(state == QuestionState::Answered).then(|| view! {
                        <footer class="plan-question-note">{move || t(locale.get(), "plan.answer_sent")}</footer>
                    })}
                    {(state == QuestionState::Expired).then(|| view! {
                        <footer class="plan-question-note expired">{move || t(locale.get(), "plan.question.expired")}</footer>
                    })}
                </section>
            }.into_view()
        }
        ChatItem::RiskHints(report) => render_risk_report(report.clone(), locale),
        ChatItem::Review(report) => {
            let report = report.clone();
            let count = report.findings.len();
            let unreviewable = report.review_status == "unreviewable";
            let coverage = report.evidence_coverage.to_string();
            let count_text = count.to_string();
            let all_resolved = count > 0
                && report
                    .findings
                    .iter()
                    .all(|finding| finding.status == "resolved");
            let has_unaddressed = report
                .findings
                .iter()
                .any(|finding| finding.status == "unaddressed");
            let copy = format!(
                "{}\n\n{}",
                report.summary,
                report
                    .findings
                    .iter()
                    .map(|finding| format!(
                        "- {}\n  Evidence: {}\n  Fix: {}",
                        finding.claim, finding.evidence, finding.fix
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            let model = match (report.reviewer_model.trim(), report.reviewer_effort.trim()) {
                ("", "") => String::new(),
                (model, "") => model.to_string(),
                ("", effort) => effort.to_string(),
                (model, effort) => format!("{model} · {effort}"),
            };
            let summary = report.summary.clone();
            let coverage_gaps = report.coverage_gaps.clone();
            let findings = report
                .findings
                .into_iter()
                .enumerate()
                .map(|(index, finding)| {
                    let resolved = finding.status == "resolved";
                    let status_key = match finding.status.as_str() {
                        "resolved" => "review.resolved",
                        "unaddressed" => "review.unaddressed",
                        _ => "review.open",
                    };
                    let verdict_class = format!("review-pill verdict {}", finding.verdict);
                    let severity_class = format!("review-pill severity {}", finding.severity);
                    let message_index = finding.message_index;
                    view! {
                        <div class="review-finding" class:resolved=resolved>
                            <div class="review-finding-head">
                                <span class="review-finding-number">{index + 1}</span>
                                <span class=verdict_class>{finding.verdict}</span>
                                <span class=severity_class>{finding.severity}</span>
                                <span class="review-pill status">{move || t(locale.get(), status_key)}</span>
                                <button type="button" class="tool-btn review-jump"
                                    on:click=move |_| on_review_jump.call(message_index)>
                                    {move || t(locale.get(), "review.go_to_transcript")}
                                </button>
                            </div>
                            <div class="review-claim">{finding.claim}</div>
                            <div class="review-detail">
                                <strong>{move || t(locale.get(), "review.evidence")}</strong>
                                <span>{finding.evidence}</span>
                            </div>
                            <div class="review-detail">
                                <strong>{move || t(locale.get(), "review.fix")}</strong>
                                <span>{finding.fix}</span>
                            </div>
                        </div>
                    }
                })
                .collect_view();
            view! {
                <div class="review-card">
                    <div class="review-head">
                        <span class="review-badge">{crate::app_support::compose_icon("review")}</span>
                        <span>{move || t(locale.get(), "review.title")}</span>
                        <span class="review-count">{move || tf(locale.get(), "review.findings_n", &[("n", &count_text)])}</span>
                        {(!model.is_empty()).then(|| view! { <span class="review-model">{model}</span> })}
                        <button type="button" class="tool-btn card-copy"
                            title=move || t(locale.get(), "ctx.copy_message")
                            on:click=move |_| copy_text(copy.clone())>
                            {move || t(locale.get(), "msg.copy")}
                        </button>
                    </div>
                    <div class="review-summary">{summary}</div>
                    {(count == 0 && !unreviewable).then(|| view! {
                        <div class="review-empty">{compose_icon("check")}{move || t(locale.get(), "review.no_findings")}</div>
                    })}
                    {unreviewable.then(|| view! {
                        <div class="review-empty review-unreviewable">
                            {compose_icon("circle-alert")}{move || tf(locale.get(), "review.unreviewable", &[("pct", &coverage)])}
                        </div>
                    })}
                    {(!coverage_gaps.is_empty()).then(|| view! {
                        <details class="review-coverage-gaps">
                            <summary>{move || t(locale.get(), "review.coverage_gaps")}</summary>
                            <ul>{coverage_gaps.into_iter().map(|gap| view! { <li>{gap}</li> }).collect_view()}</ul>
                        </details>
                    })}
                    {findings}
                    {(count > 0).then(|| view! {
                        <div class="review-foot" class:resolved=all_resolved class:unaddressed=has_unaddressed>
                            {move || {
                                let key = if all_resolved {
                                    "review.all_fixed"
                                } else if has_unaddressed {
                                    "review.needs_attention"
                                } else {
                                    "review.agent_correcting"
                                };
                                t(locale.get(), key)
                            }}
                        </div>
                    })}
                </div>
            }.into_view()
        }
    }
}
