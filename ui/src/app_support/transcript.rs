use super::*;

const MAX_IDLE_TRANSCRIPT_CACHE: usize = 8;

/// A late navigation snapshot must not overwrite an event received while it
/// was loading, including approval resolution and streaming deltas.
pub(crate) fn note_transcript_event(payload: &JsValue, revisions: RwSignal<HashMap<String, u64>>) {
    for key in ["frame_id", "frameId"] {
        if let Some(id) = js_sys::Reflect::get(payload, &JsValue::from_str(key))
            .ok()
            .and_then(|value| value.as_string())
        {
            revisions.update(|all| *all.entry(id).or_default() += 1);
            break;
        }
    }
}

pub(crate) async fn wait_for_transcript_retry() {
    let (tx, rx) = futures_channel::oneshot::channel();
    set_timeout(
        move || {
            let _ = tx.send(());
        },
        std::time::Duration::from_millis(100),
    );
    let _ = rx.await;
}

fn trim_idle_transcript_cache(
    cache: &mut HashMap<String, Vec<ChatItem>>,
    running: &HashSet<String>,
    protected: Option<&str>,
) {
    let idle_count = cache.keys().filter(|id| !running.contains(*id)).count();
    let idle = cache
        .keys()
        .filter(|id| !running.contains(*id) && protected != Some(id.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    let remove = idle_count.saturating_sub(MAX_IDLE_TRANSCRIPT_CACHE);
    // ponytail: arbitrary idle eviction is enough because SQLite is the source
    // of truth; add LRU ordering only if reload latency becomes measurable.
    for id in idle.into_iter().take(remove) {
        cache.remove(&id);
    }
}

/// Replace the visible transcript in one signal write, moving the old rows
/// into the inactive-session cache and taking cached target rows by ownership.
pub(crate) fn replace_visible_transcript(
    current_id: Option<String>,
    target_id: Option<&str>,
    fallback: Vec<ChatItem>,
    items: RwSignal<Vec<ChatItem>>,
    transcripts: RwSignal<HashMap<String, Vec<ChatItem>>>,
    running: RwSignal<HashSet<String>>,
) {
    if target_id.is_some() && current_id.as_deref() == target_id {
        return;
    }
    let _perf = crate::bindings::perf_scope("transcript.replace");
    let next = transcripts
        .try_update(|cache| {
            target_id
                .and_then(|id| cache.remove(id))
                .unwrap_or(fallback)
        })
        .unwrap_or_default();
    let previous = items
        .try_update(|visible| std::mem::replace(visible, next))
        .unwrap_or_default();
    let running = running.get_untracked();
    transcripts.update(|cache| {
        if let Some(current_id) = current_id.as_ref() {
            cache.insert(current_id.clone(), previous);
        }
        trim_idle_transcript_cache(cache, &running, current_id.as_deref());
    });
}

#[cfg(test)]
mod transcript_cache_tests {
    use super::{
        replace_visible_transcript, trim_idle_transcript_cache, MAX_IDLE_TRANSCRIPT_CACHE,
    };
    use crate::dto::ChatItem;
    use leptos::{create_runtime, create_rw_signal, SignalGetUntracked};
    use std::collections::{HashMap, HashSet};

    #[test]
    fn trims_only_idle_transcripts() {
        let running = HashSet::from(["running".to_string()]);
        let mut cache =
            HashMap::from([("running".to_string(), vec![ChatItem::User("live".into())])]);
        for index in 0..MAX_IDLE_TRANSCRIPT_CACHE + 3 {
            cache.insert(format!("idle-{index}"), Vec::new());
        }
        trim_idle_transcript_cache(&mut cache, &running, None);
        assert!(cache.contains_key("running"));
        assert_eq!(cache.len(), MAX_IDLE_TRANSCRIPT_CACHE + 1);
    }

    #[test]
    fn moves_rows_between_visible_and_cached_owners() {
        let runtime = create_runtime();
        let items = create_rw_signal(vec![ChatItem::User("session-a".into())]);
        let transcripts = create_rw_signal(HashMap::from([(
            "b".to_string(),
            vec![ChatItem::User("session-b".into())],
        )]));
        let running = create_rw_signal(HashSet::new());

        replace_visible_transcript(
            Some("a".into()),
            Some("b"),
            Vec::new(),
            items,
            transcripts,
            running,
        );

        assert!(matches!(
            items.get_untracked().as_slice(),
            [ChatItem::User(text)] if text == "session-b"
        ));
        let cache = transcripts.get_untracked();
        assert!(!cache.contains_key("b"));
        assert!(matches!(
            cache.get("a").map(Vec::as_slice),
            Some([ChatItem::User(text)]) if text == "session-a"
        ));
        runtime.dispose();
    }
}

/// Map the reviewer's `[msg:N]` index to the live UI row. Usage, reviewer
/// handoffs, approvals, and review cards are UI-only and must not shift it.
pub(crate) fn review_message_ui_index(items: &[ChatItem], message_index: usize) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| match item {
            ChatItem::User(text) | ChatItem::Assistant { text, .. } | ChatItem::Reasoning(text) => {
                !text.trim().is_empty()
            }
            ChatItem::BranchMerge { text, .. } => !text.trim().is_empty(),
            ChatItem::Tool { name, .. } => name != "attempt_completion",
            ChatItem::AcpTool { .. } | ChatItem::Plan(_) | ChatItem::Question(_) => true,
            ChatItem::QueuedUser { .. }
            | ChatItem::FileChanged(_)
            | ChatItem::ApprovalPending { .. }
            | ChatItem::AcpPermission { .. }
            | ChatItem::Usage { .. }
            | ChatItem::Compaction { .. }
            | ChatItem::ReviewTransition { .. }
            | ChatItem::Review(_)
            | ChatItem::RiskHints(_)
            | ChatItem::AppContextNotice(_)
            | ChatItem::System(_)
            | ChatItem::Checkpoint(_) => false,
        })
        .nth(message_index)
        .map(|(ui_index, _)| ui_index)
}

/// The transcript row a risk note is about, among the rows of its turn
/// (`turn` is the turn's user row up to the next one). Tool rows are found by
/// their place among the turn's tool rows and must carry the tool's name; a
/// note on the request or the answer goes to that row. A note this window
/// cannot place gets no row: no mark is better than one on the wrong step.
fn risk_note_row(
    items: &[ChatItem],
    turn: std::ops::Range<usize>,
    note: &RiskNote,
) -> Option<usize> {
    if note.anchor == "USER" {
        return Some(turn.start);
    }
    if note.anchor == "ANSWER" {
        return turn.rev().find(|index| {
            matches!(&items[*index], ChatItem::Assistant { text, .. }
                if !text.trim().is_empty() && !text.starts_with("Error: "))
        });
    }
    let tool = note.anchor.strip_prefix("TOOL:")?;
    let index = turn
        .filter(|index| match &items[*index] {
            ChatItem::Tool { name, .. } => name != "attempt_completion",
            ChatItem::AcpTool { .. } | ChatItem::Plan(_) | ChatItem::Question(_) => true,
            _ => false,
        })
        .nth(note.tool_index?)?;
    let same_tool = match &items[index] {
        ChatItem::Tool { name, .. } => name == tool,
        ChatItem::AcpTool { .. } => tool.starts_with("acp:"),
        ChatItem::Plan(_) | ChatItem::Question(_) => true,
        _ => false,
    };
    same_tool.then_some(index)
}

/// Rows of the turn a risk report is about. `user_offset` is how many user
/// turns precede the loaded window.
fn risk_turn_rows(
    items: &[ChatItem],
    user_rows: &[usize],
    user_offset: usize,
    turn_index: usize,
) -> Option<std::ops::Range<usize>> {
    let local = turn_index.checked_sub(user_offset)?;
    let start = *user_rows.get(local)?;
    let end = user_rows.get(local + 1).copied().unwrap_or(items.len());
    Some(start..end)
}

fn user_rows(items: &[ChatItem]) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }))
        .map(|(index, _)| index)
        .collect()
}

/// Every risk note the loaded transcript can place, by the row it is about.
pub(crate) fn risk_marks_for(
    items: &[ChatItem],
    user_offset: usize,
) -> HashMap<usize, Vec<RiskNote>> {
    let mut marks = HashMap::<usize, Vec<RiskNote>>::new();
    if !items
        .iter()
        .any(|item| matches!(item, ChatItem::RiskHints(_)))
    {
        return marks;
    }
    let user_rows = user_rows(items);
    for item in items {
        let ChatItem::RiskHints(report) = item else {
            continue;
        };
        let Some(turn) = risk_turn_rows(items, &user_rows, user_offset, report.turn_index) else {
            continue;
        };
        for note in &report.notes {
            if let Some(row) = risk_note_row(items, turn.clone(), note) {
                marks.entry(row).or_default().push(note.clone());
            }
        }
    }
    marks
}

/// The row to show for one note of a report, when this window can place it.
pub(crate) fn risk_note_ui_index(
    items: &[ChatItem],
    user_offset: usize,
    turn_index: usize,
    note: &RiskNote,
) -> Option<usize> {
    let turn = risk_turn_rows(items, &user_rows(items), user_offset, turn_index)?;
    risk_note_row(items, turn, note)
}

/// Show a turn's risk report under that turn: it arrives after the turn
/// ended, when a later one may already be on screen. The same turn's report
/// arriving again replaces the one shown, and a report without notes takes
/// it away: the turn was looked at again and nothing needs a second look.
pub(crate) fn upsert_risk_report(
    items: &mut Vec<ChatItem>,
    report: RiskReport,
    user_offset: usize,
) {
    let shown = items
        .iter()
        .position(|item| matches!(item, ChatItem::RiskHints(current) if current.id == report.id));
    if report.notes.is_empty() {
        if let Some(index) = shown {
            items.remove(index);
        }
        return;
    }
    if let Some(index) = shown {
        items[index] = ChatItem::RiskHints(report);
        return;
    }
    let end = risk_turn_rows(items, &user_rows(items), user_offset, report.turn_index)
        .map_or_else(|| trailing_queue_start(items), |turn| turn.end);
    items.insert(end, ChatItem::RiskHints(report));
}

#[cfg(test)]
mod risk_mark_tests {
    use super::{risk_marks_for, risk_note_ui_index, upsert_risk_report};
    use crate::dto::{ChatItem, RiskNote, RiskReport};

    fn assistant(text: &str) -> ChatItem {
        ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: vec![],
        }
    }

    fn tool(name: &str) -> ChatItem {
        ChatItem::Tool {
            name: name.into(),
            ok: Some(true),
            input: "code".into(),
            output: "out".into(),
            started_at_ms: None,
            duration_ms: None,
        }
    }

    fn note(anchor: &str, tool_index: Option<usize>, title: &str) -> RiskNote {
        RiskNote {
            step: 0,
            anchor: anchor.into(),
            tool_index,
            category: "requirement".into(),
            title: title.into(),
            detail: String::new(),
            suggestion: String::new(),
            severity: "medium".into(),
        }
    }

    fn report(turn_index: usize, notes: Vec<RiskNote>) -> RiskReport {
        RiskReport {
            id: format!("risk:f:{turn_index}"),
            turn_index,
            summary: "checked".into(),
            notes,
            advisor_model: String::new(),
            advisor_effort: String::new(),
        }
    }

    fn two_turns() -> Vec<ChatItem> {
        vec![
            ChatItem::User("first".into()),
            tool("python"),
            assistant("first answer"),
            ChatItem::User("second".into()),
            ChatItem::Reasoning("thinking".into()),
            tool("python"),
            assistant("merging next"),
            tool("shell"),
            tool("attempt_completion"),
            assistant("second answer"),
        ]
    }

    #[test]
    fn notes_land_on_the_tool_step_request_and_answer_of_their_own_turn() {
        let mut items = two_turns();
        upsert_risk_report(
            &mut items,
            report(
                1,
                vec![
                    note("TOOL:shell", Some(1), "merge"),
                    note("TOOL:python", Some(0), "test"),
                    note("ANSWER", None, "claim"),
                    note("USER", None, "request"),
                    note("ASSISTANT", None, "commentary"),
                ],
            ),
            0,
        );
        // Shown under its turn, here the end of the transcript.
        assert!(matches!(items.last(), Some(ChatItem::RiskHints(_))));
        let marks = risk_marks_for(&items, 0);
        let titles = |row: usize| {
            marks.get(&row).map(|notes| {
                notes
                    .iter()
                    .map(|note| note.title.as_str())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(titles(7), Some(vec!["merge"]));
        assert_eq!(titles(5), Some(vec!["test"]));
        assert_eq!(titles(9), Some(vec!["claim"]));
        assert_eq!(titles(3), Some(vec!["request"]));
        // Commentary between steps has no row of its own to mark, and the
        // first turn's step is not touched.
        assert_eq!(marks.len(), 4);
        assert_eq!(titles(1), None);
    }

    #[test]
    fn a_report_for_an_earlier_turn_goes_under_that_turn_and_is_replaced_in_place() {
        let mut items = two_turns();
        upsert_risk_report(
            &mut items,
            report(0, vec![note("TOOL:python", Some(0), "old")]),
            0,
        );
        assert!(matches!(&items[3], ChatItem::RiskHints(_)));
        assert!(matches!(&items[4], ChatItem::User(text) if text == "second"));
        assert_eq!(risk_marks_for(&items, 0)[&1][0].title, "old");

        upsert_risk_report(
            &mut items,
            report(0, vec![note("TOOL:python", Some(0), "new")]),
            0,
        );
        assert_eq!(items.len(), 11);
        assert_eq!(risk_marks_for(&items, 0)[&1][0].title, "new");

        // Analyzed again with nothing to flag: the card and its marks go.
        upsert_risk_report(&mut items, report(0, vec![]), 0);
        assert_eq!(items.len(), 10);
        assert!(risk_marks_for(&items, 0).is_empty());
        // A turn that never had notes gets no card for an empty report.
        upsert_risk_report(&mut items, report(1, vec![]), 0);
        assert_eq!(items.len(), 10);
    }

    #[test]
    fn a_note_the_window_cannot_place_gets_no_mark() {
        let mut items = two_turns();
        upsert_risk_report(
            &mut items,
            report(
                1,
                vec![
                    // The second tool row of the turn is `shell`, not `python`.
                    note("TOOL:python", Some(1), "wrong tool"),
                    note("TOOL:python", Some(7), "no such step"),
                ],
            ),
            0,
        );
        assert!(risk_marks_for(&items, 0).is_empty());

        // A window that starts at the second turn knows it as turn 1.
        let mut paged = two_turns().split_off(3);
        let placed = note("TOOL:python", Some(0), "test");
        assert_eq!(risk_note_ui_index(&paged, 1, 1, &placed), Some(2));
        // The first turn is not loaded: its report has no rows here.
        assert_eq!(risk_note_ui_index(&paged, 1, 0, &placed), None);
        upsert_risk_report(&mut paged, report(0, vec![placed]), 1);
        assert!(risk_marks_for(&paged, 1).is_empty());
    }
}

#[cfg(test)]
mod iteration_limit_tests {
    use super::*;

    #[test]
    fn the_iteration_limit_mark_follows_each_sessions_last_turn() {
        let mut sessions = HashSet::new();
        assert!(mark_iteration_limit(&mut sessions, "a", true));
        // Marking again, or clearing a session that has no mark, changes nothing.
        assert!(!mark_iteration_limit(&mut sessions, "a", true));
        assert!(!mark_iteration_limit(&mut sessions, "b", false));
        assert!(sessions.contains("a") && !sessions.contains("b"));
        // The next turn of that session clears its own mark only.
        assert!(mark_iteration_limit(&mut sessions, "b", true));
        assert!(mark_iteration_limit(&mut sessions, "a", false));
        assert_eq!(sessions, HashSet::from(["b".to_string()]));
    }
}

#[cfg(test)]
mod review_jump_tests {
    use super::{
        browser_offline_notice_from_items, browser_setup_live_retrieval,
        composer_text_from_user_message, last_user_composer_text, review_message_ui_index,
    };
    use crate::dto::{ChatItem, ContextUsage, ReviewTransitionPhase};

    fn assistant(text: &str) -> ChatItem {
        ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: vec![],
        }
    }

    #[test]
    fn review_indices_ignore_ui_only_rows() {
        let items = vec![
            ChatItem::User("earlier question".into()),
            assistant("earlier answer"),
            ChatItem::Usage {
                input: 10,
                output: 2,
                reasoning: 0,
                cached: 0,
                ctx_tokens: 0,
                max_context: 0,
                context_usage: ContextUsage::default(),
            },
            ChatItem::ReviewTransition {
                phase: ReviewTransitionPhase::Reviewing,
                model: None,
            },
            ChatItem::User("current question".into()),
            assistant("problematic answer"),
        ];

        assert_eq!(review_message_ui_index(&items, 3), Some(5));
    }

    #[test]
    fn editing_a_feedback_turn_excludes_hidden_diagnostics() {
        assert_eq!(
            composer_text_from_user_message(
                "The app froze\n\nFeedback context: \"Wisp version: 0.34.0\""
            ),
            "The app froze"
        );
    }

    #[test]
    fn last_user_composer_text_skips_attachment_suffixes() {
        let items = vec![
            ChatItem::User("latest rustc\n\nUploaded files: a.png".into()),
            ChatItem::Assistant {
                text: "ok".into(),
                model: None,
                resources: Vec::new(),
            },
        ];
        assert_eq!(last_user_composer_text(&items), "latest rustc");
    }

    #[test]
    fn browser_offline_notice_tracks_disconnect_then_restore() {
        let mut items = vec![
            ChatItem::User("latest rustc".into()),
            ChatItem::Tool {
                name: "web_scan".into(),
                ok: Some(false),
                input: "tabs".into(),
                output: "real-browser bridge unavailable. WISP_BROWSER_DISCONNECTED".into(),
                started_at_ms: None,
                duration_ms: None,
            },
        ];
        let notice = browser_offline_notice_from_items("s1", &items).unwrap();
        assert_eq!(notice.frame_id, "s1");
        assert_eq!(notice.retry_text, "latest rustc");

        items.push(ChatItem::Tool {
            name: "web_scan".into(),
            ok: Some(true),
            input: "tabs".into(),
            output: "{\"tabs\":[]}".into(),
            started_at_ms: None,
            duration_ms: None,
        });
        assert!(browser_offline_notice_from_items("s1", &items).is_none());
    }

    fn setup_item(live: bool) -> ChatItem {
        ChatItem::Tool {
            name: "browser_setup".into(),
            ok: Some(true),
            input: String::new(),
            output: format!(
                "{{\n  \"status\": \"{}\",\n  \"live_retrieval\": {}\n}}",
                if live { "connected" } else { "disconnected" },
                live
            ),
            started_at_ms: None,
            duration_ms: None,
        }
    }

    #[test]
    fn browser_setup_json_is_the_block_and_restore_signal() {
        let blocked = vec![ChatItem::User("latest rustc".into()), setup_item(false)];
        assert!(browser_offline_notice_from_items("s1", &blocked).is_some());

        let restored = vec![
            ChatItem::User("latest rustc".into()),
            setup_item(false),
            setup_item(true),
        ];
        assert!(
            browser_offline_notice_from_items("s1", &restored).is_none(),
            "connected browser_setup must clear an earlier disconnect"
        );
    }

    #[test]
    fn successful_live_tools_override_an_earlier_disconnected_setup() {
        let items = vec![
            ChatItem::User("CLEC12A pubmed".into()),
            setup_item(false),
            scan_item(true),
            ChatItem::Tool {
                name: "web_execute_js".into(),
                ok: Some(true),
                input: "Date()".into(),
                output: "{\"result\":\"ok\"}".into(),
                started_at_ms: None,
                duration_ms: None,
            },
            ChatItem::Assistant {
                text: "PubMed currently lists hits for CLEC12A.".into(),
                model: None,
                resources: Vec::new(),
            },
        ];
        assert!(
            browser_offline_notice_from_items("s1", &items).is_none(),
            "a later successful scan must not keep the offline banner (#887)"
        );
    }

    fn scan_item(ok: bool) -> ChatItem {
        ChatItem::Tool {
            name: "web_scan".into(),
            ok: Some(ok),
            input: "tabs".into(),
            output: if ok {
                "{\"tabs\":[{\"title\":\"PubMed\"}]}".into()
            } else {
                "real-browser bridge unavailable. WISP_BROWSER_DISCONNECTED".to_string()
            },
            started_at_ms: None,
            duration_ms: None,
        }
    }

    #[test]
    fn a_reconnecting_extension_after_a_successful_scan_keeps_the_turn_live() {
        let items = vec![
            ChatItem::User("latest rustc".into()),
            setup_item(false),
            scan_item(true),
            scan_item(false),
        ];
        assert!(
            browser_offline_notice_from_items("s1", &items).is_none(),
            "one successful retrieval means the answer has live results (#921)"
        );
    }

    #[test]
    fn the_notice_describes_the_latest_turn_only() {
        let mut items = vec![
            ChatItem::User("latest rustc".into()),
            scan_item(false),
            ChatItem::Assistant {
                text: "Connect the extension first.".into(),
                model: None,
                resources: Vec::new(),
            },
        ];
        assert!(browser_offline_notice_from_items("s1", &items).is_some());

        items.push(ChatItem::User("read this page".into()));
        assert!(
            browser_offline_notice_from_items("s1", &items).is_none(),
            "a new turn starts without an offline verdict"
        );
    }

    #[test]
    fn a_truncated_setup_dump_still_reports_live_retrieval() {
        let truncated = format!(
            "{{\n  \"status\": \"disconnected\",\n  \"live_retrieval\": false,\n  \"steps\": [\"{}",
            "x".repeat(64)
        );
        assert_eq!(browser_setup_live_retrieval(&truncated), Some(false));
        assert_eq!(
            browser_setup_live_retrieval("{\"status\":\"connected\"}"),
            Some(true)
        );
        assert_eq!(browser_setup_live_retrieval("not json"), None);
    }
}

pub(crate) const BROWSER_DISCONNECTED_MARKER: &str = "WISP_BROWSER_DISCONNECTED";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BrowserOfflineNotice {
    pub frame_id: String,
    pub retry_text: String,
}

/// Apply a recomputed verdict for one session without disturbing another
/// session's banner.
pub(crate) fn set_browser_offline_notice(
    notice: RwSignal<Option<BrowserOfflineNotice>>,
    frame_id: &str,
    next: Option<BrowserOfflineNotice>,
) {
    match next {
        Some(next) => notice.set(Some(next)),
        None => notice.update(|current| {
            if current.as_ref().is_some_and(|row| row.frame_id == frame_id) {
                *current = None;
            }
        }),
    }
}

/// Record whether `frame_id`'s last turn stopped at the iteration limit, and
/// say whether that changed anything.
pub(crate) fn mark_iteration_limit(
    sessions: &mut HashSet<String>,
    frame_id: &str,
    at_limit: bool,
) -> bool {
    if at_limit {
        sessions.insert(frame_id.to_string())
    } else {
        sessions.remove(frame_id)
    }
}

/// Signal wrapper for `mark_iteration_limit`. It writes only on a change, so
/// an ordinary turn end or turn start does not wake the thread.
pub(crate) fn set_iteration_limit_notice(
    sessions: RwSignal<HashSet<String>>,
    frame_id: &str,
    at_limit: bool,
) {
    if sessions.with_untracked(|all| all.contains(frame_id)) != at_limit {
        sessions.update(|all| {
            mark_iteration_limit(all, frame_id, at_limit);
        });
    }
}

pub(crate) fn last_user_composer_text(items: &[ChatItem]) -> String {
    items
        .iter()
        .rev()
        .find_map(|item| match item {
            ChatItem::User(text) => Some(composer_text_from_user_message(text)),
            _ => None,
        })
        .unwrap_or_default()
}

fn is_live_retrieval_tool(name: &str) -> bool {
    matches!(
        name,
        "web_scan" | "web_open_tab" | "web_execute_js" | "web_screenshot"
    )
}

pub(crate) fn is_browser_retrieval_tool(name: &str) -> bool {
    name == "browser_setup" || is_live_retrieval_tool(name)
}

/// `browser_setup` returns a long JSON dump that the transcript bounds, so read
/// the flag as text: a truncated copy still carries the head fields.
pub(crate) fn browser_setup_live_retrieval(content: &str) -> Option<bool> {
    if let Some((_, tail)) = content.split_once("\"live_retrieval\"") {
        let value = tail.trim_start().trim_start_matches(':').trim_start();
        if value.starts_with("true") {
            return Some(true);
        }
        if value.starts_with("false") {
            return Some(false);
        }
    }
    let value = serde_json::from_str::<serde_json::Value>(content).ok()?;
    match value.get("status").and_then(|v| v.as_str()) {
        Some("connected") => Some(true),
        Some(_) => Some(false),
        None => None,
    }
}

/// A refused live-retrieval attempt: `browser_setup` reports it as data, the
/// retrieval tools fail with the bridge's disconnect marker.
fn browser_retrieval_blocked(name: &str, ok: bool, content: &str) -> bool {
    if name == "browser_setup" {
        return browser_setup_live_retrieval(content) == Some(false);
    }
    is_live_retrieval_tool(name) && !ok && content.contains(BROWSER_DISCONNECTED_MARKER)
}

/// Live page data actually reached this turn. The disconnect marker is checked
/// because a replayed transcript reports every persisted tool row as ok.
fn browser_retrieval_succeeded(name: &str, ok: bool, content: &str) -> bool {
    is_live_retrieval_tool(name) && ok && !content.contains(BROWSER_DISCONNECTED_MARKER)
}

/// The banner speaks about the answer on screen, so only the latest turn counts.
/// The extension's service worker sleeps and reconnects on a one-minute alarm, so
/// a turn routinely mixes refused attempts with successful ones; one success
/// means the answer does contain live results (#887, #921).
pub(crate) fn browser_offline_notice_from_items(
    frame_id: &str,
    items: &[ChatItem],
) -> Option<BrowserOfflineNotice> {
    let turn_start = items
        .iter()
        .rposition(|item| matches!(item, ChatItem::User(_)))
        .map_or(0, |index| index + 1);
    let mut blocked = false;
    for item in &items[turn_start..] {
        let ChatItem::Tool {
            name,
            ok: Some(ok),
            output,
            ..
        } = item
        else {
            continue;
        };
        if browser_retrieval_succeeded(name, *ok, output) {
            return None;
        }
        if browser_retrieval_blocked(name, *ok, output) {
            blocked = true;
        } else if name == "browser_setup" && browser_setup_live_retrieval(output) == Some(true) {
            blocked = false;
        }
    }
    blocked.then(|| BrowserOfflineNotice {
        frame_id: frame_id.to_string(),
        retry_text: last_user_composer_text(items),
    })
}

pub(crate) fn composer_text_from_user_message(text: &str) -> String {
    [
        "\n\nUploaded files: ",
        "\n\nAttached artifacts: ",
        "\n\nAttached sessions: ",
        "\n\nProject context: ",
        "\n\nSelected skills: ",
        "\n\nSelected workflows: ",
        "\n\nTarget environments: ",
        "\n\nTarget runtimes: ",
        "\n\nAI source-edit instruction: ",
        "\n\nFeedback context: ",
    ]
    .iter()
    .filter_map(|marker| text.find(marker))
    .min()
    .map(|idx| text[..idx].trim().to_string())
    .unwrap_or_else(|| text.to_string())
}

pub(crate) fn user_message_index(items: &[ChatItem], ui_index: usize) -> Option<usize> {
    if !matches!(items.get(ui_index), Some(ChatItem::User(_))) {
        return None;
    }
    Some(
        items
            .iter()
            .take(ui_index + 1)
            .filter(|item| matches!(item, ChatItem::User(_)))
            .count()
            .saturating_sub(1),
    )
}

/// Merge saved epoch details without replacing live/queued transcript rows.
pub(crate) fn apply_context_state(
    items: &mut [ChatItem],
    state: &SessionContextState,
    resolve_pending: bool,
) {
    for &epoch in &state.undone_epochs {
        apply_compaction_undone(items, epoch);
    }
    for card in &state.compactions {
        let known = items.iter().position(|item| {
            matches!(item,
            ChatItem::Compaction { epoch: Some(epoch), .. } if *epoch == card.epoch)
        });
        // Only the newest epoch can resolve a live flag emitted before the
        // turn's persist flush. Earlier same-sized flags remain untouched.
        let pending = (resolve_pending && card.epoch == state.head_epoch)
            .then(|| {
                items.iter().rposition(|item| {
                    matches!(item,
            ChatItem::Compaction { epoch: None, before, after, strategy, .. }
                if *before == card.before && *after == card.after && *strategy == card.strategy)
                })
            })
            .flatten();
        if let Some(index) = known.or(pending) {
            items[index] = card.clone().into_chat();
        }
    }
}

/// Mark the compaction card for `epoch` as undone after `CompactionUndone`.
pub(crate) fn apply_compaction_undone(items: &mut [ChatItem], epoch: u64) {
    let mut restored_tokens = None;
    for item in items.iter_mut() {
        let ChatItem::Compaction {
            epoch: Some(item_epoch),
            before,
            undone,
            can_undo,
            undo_reason,
            ..
        } = item
        else {
            continue;
        };
        if *item_epoch != epoch {
            continue;
        }
        if !*undone {
            restored_tokens = Some(*before);
        }
        *undone = true;
        *can_undo = false;
        *undo_reason = Some("undone".into());
    }
    if let Some(before) = restored_tokens {
        let end = trailing_queue_start(items);
        if let Some(index) = items[..end]
            .iter()
            .rposition(|row| matches!(row, ChatItem::Usage { .. }))
        {
            if let ChatItem::Usage {
                ctx_tokens,
                context_usage,
                ..
            } = &mut items[index]
            {
                *ctx_tokens = before;
                *context_usage = ContextUsage {
                    conversation: before,
                    ..ContextUsage::default()
                };
            }
            // The restored estimate is newer than the compaction cards, while
            // billing totals still belong to this same turn.
            items[index..end].rotate_left(1);
        }
    }
}

/// UI index of the user bubble at visual `kept_from` (plus `user_offset`).
pub(crate) fn compaction_rewind_ui_index(
    items: &[ChatItem],
    user_offset: usize,
    kept_from: usize,
) -> Option<usize> {
    let mut seen = user_offset;
    for (ui_index, item) in items.iter().enumerate() {
        if !matches!(item, ChatItem::User(_)) {
            continue;
        }
        if seen == kept_from {
            return Some(ui_index);
        }
        seen += 1;
    }
    None
}

pub(crate) fn compaction_undo_reason_key(reason: &str) -> &'static str {
    match reason {
        "undone" => "chat.compaction_undo_reason_undone",
        "not_head" => "chat.compaction_undo_reason_not_head",
        "has_new_turns" => "chat.compaction_undo_reason_has_new_turns",
        _ => "chat.compaction_undo_reason_has_new_turns",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedTurnRow {
    pub id: u64,
    pub text: String,
    pub user_index: usize,
}

/// Parked follow-ups for the composer card, with outline `data-user-index`
/// values that stay aligned with `user_turn_index`.
pub(crate) fn queued_turn_rows(items: &[ChatItem], user_offset: usize) -> Vec<QueuedTurnRow> {
    let mut n = 0;
    let mut rows = Vec::new();
    for item in items {
        match item {
            ChatItem::User(_) => n += 1,
            ChatItem::QueuedUser { id, text } => {
                rows.push(QueuedTurnRow {
                    id: *id,
                    text: text.clone(),
                    user_index: user_offset + n,
                });
                n += 1;
            }
            _ => {}
        }
    }
    rows
}

pub(crate) fn user_turn_index(items: &[ChatItem], ui_index: usize) -> Option<usize> {
    if !matches!(
        items.get(ui_index),
        Some(ChatItem::User(_) | ChatItem::QueuedUser { .. })
    ) {
        return None;
    }
    Some(
        items
            .iter()
            .take(ui_index + 1)
            .filter(|item| matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }))
            .count()
            .saturating_sub(1),
    )
}

/// Return the stable user-turn index owning any row in that turn. Unlike
/// `user_turn_index`, this intentionally maps assistant/tool rows back to the
/// most recent user row so turn-boundary actions can live on the reply.
pub(crate) fn owning_user_turn_index(items: &[ChatItem], ui_index: usize) -> Option<usize> {
    items
        .iter()
        .take(ui_index + 1)
        .filter(|item| matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }))
        .count()
        .checked_sub(1)
}

/// Keep the persisted epoch prefix, then append turns accepted after that
/// snapshot. Absolute user indices survive full-transcript paging/trimming.
pub(crate) fn model_context_with_live_turns(
    snapshot: &[ChatItem],
    transcript: &[ChatItem],
    user_offset: usize,
    live_from: Option<usize>,
) -> Vec<ChatItem> {
    let mut rows = snapshot.to_vec();
    let Some(live_from) = live_from else {
        return rows;
    };
    let mut user_index = user_offset;
    let start = transcript.iter().position(|row| {
        if !matches!(row, ChatItem::User(_)) {
            return false;
        }
        let matches = user_index >= live_from;
        user_index += 1;
        matches
    });
    if let Some(start) = start {
        rows.extend(
            transcript[start..]
                .iter()
                .filter(|row| {
                    matches!(
                        row,
                        ChatItem::User(_)
                            | ChatItem::Assistant { .. }
                            | ChatItem::Tool { .. }
                            | ChatItem::Reasoning(_)
                            | ChatItem::AcpTool { .. }
                    )
                })
                .cloned(),
        );
    }
    rows
}

/// Whether a transcript row is still in the model's current working set.
/// Compaction / usage / system / checkpoint rows are the in-context divider.
pub(crate) fn item_in_context(
    items: &[ChatItem],
    ui_index: usize,
    user_offset: usize,
    from: Option<usize>,
) -> bool {
    let Some(from) = from else {
        return true;
    };
    match items.get(ui_index) {
        Some(
            ChatItem::Compaction { .. }
            | ChatItem::Usage { .. }
            | ChatItem::System(_)
            | ChatItem::Checkpoint(_),
        ) => true,
        Some(_) => {
            owning_user_turn_index(items, ui_index).is_none_or(|turn| user_offset + turn >= from)
        }
        None => true,
    }
}

pub(crate) fn transcript_item_timestamp(
    items: &[ChatItem],
    ui_index: usize,
    user_offset: usize,
    outline: &[SessionOutlineItem],
) -> Option<i64> {
    let item = items.get(ui_index)?;
    if !matches!(
        item,
        ChatItem::User(_) | ChatItem::QueuedUser { .. } | ChatItem::Assistant { .. }
    ) {
        return None;
    }
    let user_index = items
        .iter()
        .take(ui_index + 1)
        .filter(|item| matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }))
        .count()
        .checked_sub(1)?
        + user_offset;
    let entry = outline
        .iter()
        .find(|entry| entry.user_index == user_index)?;
    match item {
        ChatItem::User(_) | ChatItem::QueuedUser { .. } => {
            entry.sent_at.filter(|timestamp| *timestamp > 0)
        }
        ChatItem::Assistant { .. } => entry.response_at.filter(|timestamp| *timestamp > 0),
        _ => None,
    }
}

pub(crate) fn turn_duration_ms(sent_at: Option<i64>, response_at: Option<i64>) -> Option<u64> {
    let sent_at = sent_at.filter(|timestamp| *timestamp > 0)?;
    let response_at = response_at.filter(|timestamp| *timestamp >= sent_at)?;
    Some(response_at.saturating_sub(sent_at) as u64 * 1_000)
}

pub(crate) fn merge_conversation_outline(
    persisted: &[SessionOutlineItem],
    items: &[ChatItem],
    user_offset: usize,
) -> Vec<SessionOutlineItem> {
    let mut persisted = persisted.to_vec();
    if !persisted
        .windows(2)
        .all(|window| window[0].user_index <= window[1].user_index)
    {
        persisted.sort_by_key(|entry| entry.user_index);
    }
    let live = items
        .iter()
        .filter_map(|item| match item {
            ChatItem::User(text) | ChatItem::QueuedUser { text, .. } => Some(text),
            _ => None,
        })
        .enumerate()
        .map(|(local_index, text)| SessionOutlineItem {
            user_index: user_offset + local_index,
            seq: None,
            text: text.clone(),
            sent_at: None,
            response_at: None,
        })
        .collect::<Vec<_>>();

    // Both inputs are ordered by user index, so merge once instead of finding
    // every live turn in the growing persisted vector and sorting afterwards.
    let mut outline = Vec::with_capacity(persisted.len() + live.len());
    let mut persisted = persisted.into_iter().peekable();
    let mut live = live.into_iter().peekable();
    while let (Some(saved), Some(current)) = (persisted.peek(), live.peek()) {
        match saved.user_index.cmp(&current.user_index) {
            std::cmp::Ordering::Less => outline.push(persisted.next().unwrap()),
            std::cmp::Ordering::Greater => outline.push(live.next().unwrap()),
            std::cmp::Ordering::Equal => {
                let mut saved = persisted.next().unwrap();
                saved.text = live.next().unwrap().text;
                outline.push(saved);
            }
        }
    }
    outline.extend(persisted);
    outline.extend(live);
    outline
}

pub(crate) fn conversation_outline_target_is_loaded(
    items: &[ChatItem],
    user_offset: usize,
    target: usize,
) -> bool {
    let loaded = items
        .iter()
        .filter(|item| matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }))
        .count();
    (user_offset..user_offset + loaded).contains(&target)
}

/// Return a DOM-sized transcript slice without splitting a user turn. A
/// `requested_start` of `usize::MAX` follows the newest available turns.
pub(crate) fn transcript_render_window(
    items: &[ChatItem],
    requested_start: usize,
    max_user_turns: usize,
) -> (std::ops::Range<usize>, usize, usize) {
    let user_rows = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }).then_some(index)
        })
        .collect::<Vec<_>>();
    let total = user_rows.len();
    if total == 0 {
        return (0..items.len(), 0, 0);
    }
    let max_user_turns = max_user_turns.max(1);
    let latest_start = total.saturating_sub(max_user_turns);
    let start = if requested_start == usize::MAX {
        latest_start
    } else {
        requested_start.min(latest_start)
    };
    let end = (start + max_user_turns).min(total);
    let first_item = if start == 0 { 0 } else { user_rows[start] };
    let last_item = if end == total {
        items.len()
    } else {
        user_rows[end]
    };
    (first_item..last_item, start, total)
}

/// Turns drawn in the frame that answers a conversation switch. The view opens
/// at the latest message, so these are the ones on screen.
pub(crate) const TRANSCRIPT_FIRST_PAINT_TURNS: usize = 3;
/// Turns added above them in each later frame until the window is full.
pub(crate) const TRANSCRIPT_FILL_STEP_TURNS: usize = 3;
/// Frames to wait for a page that never arrives before filling anyway.
const TRANSCRIPT_FILL_WAIT_FRAMES: u32 = 1200;

/// Grow the tail window opened by a conversation switch to `full_turns`, a few
/// turns per frame.
///
/// Rendering a whole 20-turn window in the frame that answers the click made
/// that frame as long as the conversation was heavy (hundreds of rows laid out
/// to show the last dozen). The switch now draws `TRANSCRIPT_FIRST_PAINT_TURNS`
/// and this adds the rest above them, each step after a paint and with the
/// view held in place. It waits for the saved page first, so an uncached
/// conversation is not "filled" while it is still empty, and stops when a
/// later switch (`epoch`) takes over.
pub(crate) fn fill_transcript_tail(
    session_id: String,
    epoch: u64,
    full_turns: usize,
    load_epoch: RwSignal<u64>,
    loading: RwSignal<Option<String>>,
    active_session: RwSignal<Option<String>>,
    tail_turns: RwSignal<usize>,
) {
    fn step(
        session_id: String,
        epoch: u64,
        full_turns: usize,
        frames_waited: u32,
        load_epoch: RwSignal<u64>,
        loading: RwSignal<Option<String>>,
        active_session: RwSignal<Option<String>>,
        tail_turns: RwSignal<usize>,
    ) {
        request_animation_frame(move || {
            set_timeout(
                move || {
                    if load_epoch.try_get_untracked() != Some(epoch) {
                        return;
                    }
                    let current = tail_turns.get_untracked();
                    if current >= full_turns {
                        return;
                    }
                    // The window left this conversation some other way (a new
                    // chat, the project list): nothing is waiting to be shown
                    // first, so stop limiting whatever comes next.
                    if active_session.get_untracked().as_deref() != Some(session_id.as_str()) {
                        tail_turns.set(full_turns);
                        return;
                    }
                    let waiting = loading.get_untracked().as_deref() == Some(session_id.as_str());
                    let mut frames_waited = frames_waited;
                    if waiting && frames_waited < TRANSCRIPT_FILL_WAIT_FRAMES {
                        frames_waited += 1;
                    } else {
                        let next = next_transcript_tail_turns(current, full_turns);
                        crate::bindings::prepend_holding_chat_view(|| tail_turns.set(next));
                    }
                    step(
                        session_id,
                        epoch,
                        full_turns,
                        frames_waited,
                        load_epoch,
                        loading,
                        active_session,
                        tail_turns,
                    );
                },
                std::time::Duration::ZERO,
            );
        });
    }
    step(
        session_id,
        epoch,
        full_turns,
        0,
        load_epoch,
        loading,
        active_session,
        tail_turns,
    );
}

/// The tail window's next size while it fills: one step more, never past full.
pub(crate) fn next_transcript_tail_turns(current: usize, full_turns: usize) -> usize {
    current
        .saturating_add(TRANSCRIPT_FILL_STEP_TURNS)
        .min(full_turns)
}

/// Find the prefix that can be unloaded after a completed live turn. The
/// durable transcript remains in SQLite; this only bounds the reactive rows
/// that otherwise grow for as long as the app stays open.
pub(crate) fn transcript_tail_trim_point(
    items: &[ChatItem],
    trim_above_user_turns: usize,
    retain_user_turns: usize,
) -> Option<(usize, usize)> {
    if items
        .iter()
        .any(|item| matches!(item, ChatItem::QueuedUser { .. }))
    {
        return None;
    }
    let user_rows = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| matches!(item, ChatItem::User(_)).then_some(index))
        .collect::<Vec<_>>();
    if user_rows.len() <= trim_above_user_turns {
        return None;
    }
    let dropped_turns = user_rows.len().saturating_sub(retain_user_turns.max(1));
    Some((user_rows[dropped_turns], dropped_turns))
}

#[cfg(test)]
mod transcript_render_window_tests {
    use super::{transcript_render_window, transcript_tail_trim_point};
    use crate::dto::ChatItem;

    #[test]
    fn limits_complete_user_turns_and_can_follow_the_tail() {
        let items = (0..6)
            .flat_map(|turn| {
                [
                    ChatItem::User(format!("question {turn}")),
                    ChatItem::Assistant {
                        text: format!("answer {turn}"),
                        model: None,
                        resources: Vec::new(),
                    },
                ]
            })
            .collect::<Vec<_>>();

        assert_eq!(transcript_render_window(&items, 0, 2), (0..4, 0, 6));
        assert_eq!(
            transcript_render_window(&items, usize::MAX, 2),
            (8..12, 4, 6)
        );
        assert_eq!(transcript_render_window(&items, 2, 2), (4..8, 2, 6));
    }

    #[test]
    fn a_growing_tail_window_only_adds_rows_above_the_ones_shown() {
        use super::{next_transcript_tail_turns, TRANSCRIPT_FIRST_PAINT_TURNS};
        let items = (0..25)
            .flat_map(|turn| {
                [
                    ChatItem::User(format!("question {turn}")),
                    ChatItem::Reasoning(format!("reasoning {turn}")),
                    ChatItem::Assistant {
                        text: format!("answer {turn}"),
                        model: None,
                        resources: Vec::new(),
                    },
                ]
            })
            .collect::<Vec<_>>();
        let full = 20;
        let (full_window, ..) = transcript_render_window(&items, usize::MAX, full);
        let mut turns = TRANSCRIPT_FIRST_PAINT_TURNS;
        let (mut shown, ..) = transcript_render_window(&items, usize::MAX, turns);
        // The first paint is the newest turns, whole.
        assert_eq!(shown, 66..75);
        let mut steps = 0;
        while turns < full {
            turns = next_transcript_tail_turns(turns, full);
            let (next, ..) = transcript_render_window(&items, usize::MAX, turns);
            // Same end, earlier start, and the start is a user row.
            assert_eq!(next.end, shown.end);
            assert!(next.start < shown.start);
            assert!(matches!(items[next.start], ChatItem::User(_)));
            shown = next;
            steps += 1;
        }
        assert_eq!(shown, full_window);
        assert_eq!(steps, 6);
        // Already full: nothing left to add.
        assert_eq!(next_transcript_tail_turns(full, full), full);
        // A conversation shorter than the first paint is drawn at once.
        let (short, ..) =
            transcript_render_window(&items[..6], usize::MAX, TRANSCRIPT_FIRST_PAINT_TURNS);
        assert_eq!(short, 0..6);
    }

    #[test]
    fn trims_completed_live_history_in_page_sized_chunks() {
        let mut items = (0..5)
            .flat_map(|turn| {
                [
                    ChatItem::User(format!("question {turn}")),
                    ChatItem::Reasoning(format!("reasoning {turn}")),
                    ChatItem::Assistant {
                        text: format!("answer {turn}"),
                        model: None,
                        resources: Vec::new(),
                    },
                ]
            })
            .collect::<Vec<_>>();

        let (first_item, dropped_turns) = transcript_tail_trim_point(&items, 4, 2).unwrap();
        assert_eq!((first_item, dropped_turns), (9, 3));
        items.drain(..first_item);
        assert!(matches!(&items[0], ChatItem::User(text) if text == "question 3"));
        assert_eq!(transcript_tail_trim_point(&items, 4, 2), None);

        items.push(ChatItem::QueuedUser {
            id: 1,
            text: "queued".into(),
        });
        assert_eq!(transcript_tail_trim_point(&items, 1, 1), None);
    }
}

#[cfg(test)]
mod conversation_outline_tests {
    use super::{
        conversation_outline_target_is_loaded, item_in_context, merge_conversation_outline,
        owning_user_turn_index, queued_turn_rows, transcript_item_timestamp, turn_duration_ms,
        user_turn_index, QueuedTurnRow,
    };
    use crate::dto::{ChatItem, SessionOutlineItem};

    #[test]
    fn merges_live_turns_into_the_persisted_directory() {
        let persisted = vec![
            SessionOutlineItem {
                user_index: 0,
                seq: Some(1),
                text: "first".into(),
                sent_at: Some(100),
                response_at: Some(110),
            },
            SessionOutlineItem {
                user_index: 1,
                seq: Some(3),
                text: "stale second".into(),
                sent_at: Some(200),
                response_at: Some(210),
            },
        ];
        let items = vec![
            ChatItem::User("second".into()),
            ChatItem::Assistant {
                text: "answer".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::QueuedUser {
                id: 7,
                text: "third".into(),
            },
        ];

        assert_eq!(
            merge_conversation_outline(&persisted, &items, 1),
            vec![
                persisted[0].clone(),
                SessionOutlineItem {
                    user_index: 1,
                    seq: Some(3),
                    text: "second".into(),
                    sent_at: Some(200),
                    response_at: Some(210),
                },
                SessionOutlineItem {
                    user_index: 2,
                    seq: None,
                    text: "third".into(),
                    sent_at: None,
                    response_at: None,
                },
            ]
        );
        assert_eq!(
            transcript_item_timestamp(&items, 0, 1, &persisted),
            Some(200)
        );
        assert_eq!(
            transcript_item_timestamp(&items, 1, 1, &persisted),
            Some(210)
        );
        assert_eq!(user_turn_index(&items, 2), Some(1));
        assert_eq!(owning_user_turn_index(&items, 1), Some(0));
        assert_eq!(owning_user_turn_index(&items, 2), Some(1));
        assert!(item_in_context(&items, 0, 0, None));
        assert!(item_in_context(&items, 0, 0, Some(0)));
        assert!(!item_in_context(&items, 0, 0, Some(1)));
        assert!(item_in_context(&items, 2, 0, Some(1)));
        assert!(!item_in_context(&items, 0, 1, Some(2)));
        assert!(item_in_context(&items, 0, 1, Some(1)));
        assert!(conversation_outline_target_is_loaded(&items, 1, 2));
        assert!(!conversation_outline_target_is_loaded(&items, 1, 0));
        assert_eq!(
            queued_turn_rows(&items, 1),
            vec![QueuedTurnRow {
                id: 7,
                text: "third".into(),
                user_index: 2,
            }]
        );
    }

    #[test]
    fn composer_queue_rows_skip_sent_turns_and_keep_fifo_order() {
        let items = vec![
            ChatItem::User("already sent".into()),
            ChatItem::Assistant {
                text: "working".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::QueuedUser {
                id: 2,
                text: "first".into(),
            },
            ChatItem::QueuedUser {
                id: 3,
                text: "second".into(),
            },
        ];
        assert_eq!(
            queued_turn_rows(&items, 4),
            vec![
                QueuedTurnRow {
                    id: 2,
                    text: "first".into(),
                    user_index: 5,
                },
                QueuedTurnRow {
                    id: 3,
                    text: "second".into(),
                    user_index: 6,
                },
            ]
        );
        assert!(queued_turn_rows(&[ChatItem::User("only sent".into())], 0).is_empty());
    }

    #[test]
    fn turn_duration_uses_the_turn_boundaries() {
        assert_eq!(turn_duration_ms(Some(100), Some(480)), Some(380_000));
        assert_eq!(turn_duration_ms(Some(100), None), None);
        assert_eq!(turn_duration_ms(Some(100), Some(99)), None);
    }

    #[test]
    fn normalizes_an_old_unsorted_directory_before_merging() {
        let persisted = vec![
            SessionOutlineItem {
                user_index: 2,
                seq: Some(5),
                text: "third".into(),
                sent_at: None,
                response_at: None,
            },
            SessionOutlineItem {
                user_index: 0,
                seq: Some(1),
                text: "first".into(),
                sent_at: None,
                response_at: None,
            },
        ];

        let merged = merge_conversation_outline(&persisted, &[ChatItem::User("second".into())], 1);

        assert_eq!(
            merged
                .iter()
                .map(|entry| (entry.user_index, entry.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "first"), (1, "second"), (2, "third")]
        );
    }
}

#[cfg(test)]
mod compaction_undo_tests {
    use super::{apply_compaction_undone, compaction_rewind_ui_index, compaction_undo_reason_key};
    use crate::dto::ChatItem;

    #[test]
    fn context_refresh_updates_only_the_latest_matching_live_flag_and_preserves_other_rows() {
        let mut items = vec![
            ChatItem::User("queued message".into()),
            ChatItem::compaction(1000, 200, "auto", None),
            ChatItem::compaction(1000, 200, "auto", None),
        ];
        let state = crate::dto::SessionContextState {
            head_epoch: 3,
            compactions: vec![crate::dto::ContextCompactionDto {
                epoch: 3,
                before: 1000,
                after: 200,
                strategy: "auto".into(),
                checkpoint: Some("saved summary".into()),
                kept_from_user_index: Some(1),
                can_undo: true,
                undo_reason: None,
            }],
            ..Default::default()
        };
        super::apply_context_state(&mut items, &state, true);
        assert!(matches!(&items[0], ChatItem::User(text) if text == "queued message"));
        assert!(matches!(
            &items[1],
            ChatItem::Compaction { epoch: None, .. }
        ));
        assert!(matches!(
            &items[2],
            ChatItem::Compaction {
                epoch: Some(3),
                can_undo: true,
                ..
            }
        ));
        super::apply_context_state(&mut items, &state, false);
        assert!(matches!(
            &items[1],
            ChatItem::Compaction { epoch: None, .. }
        ));
        let mut historical_page = vec![ChatItem::compaction(1000, 200, "auto", None)];
        super::apply_context_state(&mut historical_page, &state, false);
        assert!(matches!(
            &historical_page[0],
            ChatItem::Compaction { epoch: None, .. }
        ));
    }

    #[test]
    fn loaded_compaction_fields_survive_into_chat_and_undone_mark() {
        let item = crate::dto::LoadedItem {
            role: "compaction".into(),
            text: r#"{"before":10,"after":4,"strategy":"manual","epoch":1,"checkpoint":"folded older turns","kept_from_user_index":1,"undone":false,"can_undo":true}"#.into(),
            tool_name: None,
            ok: None,
            duration_ms: None,
            input: String::new(),
            model_name: None,
            call_id: None,
            kind: None,
            status: None,
            locations: None,
            resources: Vec::new(),
        };
        let mut items = vec![
            ChatItem::User("q1".into()),
            ChatItem::User("q2".into()),
            item.into_chat(),
        ];
        match &items[2] {
            ChatItem::Compaction {
                checkpoint,
                kept_from_user_index,
                undone,
                can_undo,
                ..
            } => {
                assert_eq!(checkpoint.as_deref(), Some("folded older turns"));
                assert_eq!(*kept_from_user_index, Some(1));
                assert!(!*undone);
                assert!(*can_undo);
            }
            _ => panic!("expected ChatItem::Compaction"),
        }
        apply_compaction_undone(&mut items, 1);
        match &items[2] {
            ChatItem::Compaction {
                undone,
                can_undo,
                undo_reason,
                ..
            } => {
                assert!(*undone);
                assert!(!*can_undo);
                assert_eq!(undo_reason.as_deref(), Some("undone"));
            }
            _ => panic!("expected ChatItem::Compaction"),
        }
        assert_eq!(compaction_rewind_ui_index(&items, 0, 1), Some(1));
        assert_eq!(compaction_rewind_ui_index(&items, 2, 3), Some(1));
        assert_eq!(
            compaction_undo_reason_key("has_new_turns"),
            "chat.compaction_undo_reason_has_new_turns"
        );
    }
}

#[cfg(test)]
mod context_view_tests {
    #[test]
    fn model_context_appends_new_turns_without_replaying_the_retained_tail() {
        use super::model_context_with_live_turns;
        use crate::dto::ChatItem;
        let prefix = vec![
            ChatItem::Checkpoint("earlier context".into()),
            ChatItem::User("retained".into()),
        ];
        let live = vec![
            ChatItem::User("retained".into()),
            ChatItem::User("continued".into()),
            ChatItem::Assistant {
                text: "streaming".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::compaction(100, 30, "auto", None),
        ];
        let rows = model_context_with_live_turns(&prefix, &live, 40, Some(41));
        assert_eq!(rows.len(), 4);
        assert!(matches!(&rows[0], ChatItem::Checkpoint(text) if text == "earlier context"));
        assert!(matches!(&rows[2], ChatItem::User(text) if text == "continued"));
        assert!(matches!(&rows[3], ChatItem::Assistant { text, .. } if text == "streaming"));
        assert!(model_context_with_live_turns(&[], &live, 40, None).is_empty());
    }

    use super::item_in_context;
    use crate::dto::ChatItem;

    #[test]
    fn in_context_marks_follow_the_kept_turn_and_offset() {
        let items = vec![
            ChatItem::User("q1".into()),
            ChatItem::Assistant {
                text: "a1".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::compaction(10, 4, "manual", Some(1)),
            ChatItem::User("q2".into()),
            ChatItem::Assistant {
                text: "a2".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::Usage {
                input: 1,
                output: 1,
                reasoning: 0,
                cached: 0,
                ctx_tokens: 4,
                max_context: 10,
                context_usage: crate::dto::ContextUsage::default(),
            },
        ];
        assert!(!item_in_context(&items, 0, 0, Some(1)));
        assert!(!item_in_context(&items, 1, 0, Some(1)));
        assert!(item_in_context(&items, 2, 0, Some(1)));
        assert!(item_in_context(&items, 3, 0, Some(1)));
        assert!(item_in_context(&items, 4, 0, Some(1)));
        assert!(item_in_context(&items, 5, 0, Some(1)));
        assert!(item_in_context(&items, 0, 0, None));
        assert!(!item_in_context(&items, 3, 0, Some(2)));
        assert!(item_in_context(&items, 0, 1, Some(1)));
    }
}

pub(crate) fn focus_composer() {
    focus_element("composer-input");
}

pub(crate) fn focus_composer_at(caret: u32) {
    focus_composer();
    let Some(textarea) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("composer-input"))
        .and_then(|element| element.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
    else {
        return;
    };
    let _ = textarea.set_selection_range(caret, caret);
}

pub(crate) fn focus_element(id: &str) {
    focus_element_inner(id, false);
}

pub(crate) fn focus_and_select_element(id: &str) {
    focus_element_inner(id, true);
}

fn focus_element_inner(id: &str, select_all: bool) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(el) = doc.get_element_by_id(id) else {
        return;
    };
    let _ = el.dyn_ref::<web_sys::HtmlElement>().map(|e| e.focus());
    if !select_all {
        return;
    }
    if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
        input.select();
    } else if let Some(ta) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
        ta.select();
    }
}

pub(crate) fn focus_element_soon(id: &'static str) {
    schedule_focus(id, false);
}

/// Focus a text field after the next paint and select its contents.
/// Used by rename/create modals so Ctrl/⌘A and typing work immediately.
pub(crate) fn focus_and_select_soon(id: &'static str) {
    schedule_focus(id, true);
}

fn schedule_focus(id: &'static str, select_all: bool) {
    let focus = Closure::once(move || {
        if select_all {
            focus_and_select_element(id);
        } else {
            focus_element(id);
        }
    });
    if let Some(window) = web_sys::window() {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            focus.as_ref().unchecked_ref(),
            0,
        );
    }
    focus.forget();
}

pub(crate) fn attachment_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_string()
}
