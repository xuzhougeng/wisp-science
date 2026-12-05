//! A run's card in the transcript, as the WebView's run card has it
//! (`ui/src/chat_render.rs`, `RunMonitorCard`): which row it sits under,
//! what it says about the run and what it offers in each state. No
//! graphics.
use std::collections::HashMap;

use wisp_dto::{RunRecord, native_conversations::Item};

use crate::i18n::{fill, tr};

/// Details fetched when a historical card is opened. Requests are coalesced;
/// errors require an explicit retry. Tickets survive clearing the cache so a
/// late reply cannot overwrite a new request for the same run.
#[derive(Default)]
pub struct Details {
    entries: HashMap<String, Detail>,
    ticket: u64,
}

#[derive(Default)]
struct Detail {
    record: Option<RunRecord>,
    pending: bool,
    error: Option<String>,
    ticket: u64,
}

impl Details {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn forget_recent(&mut self, runs: &[RunRecord]) {
        self.entries
            .retain(|id, _| !runs.iter().any(|run| run.id == *id));
    }

    pub fn record(&self, id: &str) -> Option<&RunRecord> {
        self.entries.get(id)?.record.as_ref()
    }

    pub fn records(&self) -> impl Iterator<Item = &RunRecord> {
        self.entries
            .values()
            .filter_map(|detail| detail.record.as_ref())
    }

    pub fn error(&self, id: &str) -> Option<&str> {
        self.entries.get(id)?.error.as_deref()
    }

    pub fn pending(&self, id: &str) -> bool {
        self.entries.get(id).is_some_and(|detail| detail.pending)
    }

    pub fn refreshable(&self, id: &str) -> bool {
        self.entries.get(id).is_some_and(|detail| {
            !detail.pending
                && detail.error.is_none()
                && detail.record.as_ref().is_some_and(|run| going(&run.status))
        })
    }

    pub fn begin(&mut self, id: &str, refresh: bool) -> Option<u64> {
        let detail = self.entries.entry(id.to_owned()).or_default();
        if detail.pending || (!refresh && (detail.record.is_some() || detail.error.is_some())) {
            return None;
        }
        self.ticket = self.ticket.wrapping_add(1);
        detail.ticket = self.ticket;
        detail.pending = true;
        detail.error = None;
        Some(self.ticket)
    }

    /// Only the most recent request may schedule the next refresh. Closing
    /// and reopening a card during its delay must not create two pollers.
    pub fn refresh(&mut self, id: &str, ticket: u64) -> Option<u64> {
        if self.entries.get(id)?.ticket != ticket || !self.refreshable(id) {
            return None;
        }
        self.begin(id, true)
    }

    pub fn finish(&mut self, id: &str, ticket: u64, result: Result<RunRecord, String>) -> bool {
        let Some(detail) = self.entries.get_mut(id) else {
            return false;
        };
        if !detail.pending || detail.ticket != ticket {
            return false;
        }
        detail.pending = false;
        match result {
            Ok(record) if record.id == id => {
                detail.record = Some(record);
                detail.error = None;
            }
            Ok(_) => detail.error = Some(tr("The returned run does not match this card").into()),
            Err(error) => detail.error = Some(error),
        }
        true
    }

    /// Loading/error rows also affect virtual-list height.
    pub fn shape(&self, id: &str, record_shape: u64) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        record_shape.hash(&mut hash);
        self.pending(id).hash(&mut hash);
        self.error(id).hash(&mut hash);
        hash.finish()
    }
}

/// What a run's card offers besides opening the run in the Runs tab, which
/// every card does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ask aside about the run, with its live state.
    Ask,
    /// End the turn's wait on the run without touching it; the
    /// conversation is told when it ends.
    Background,
    /// Ask the run to stop.
    Cancel,
    /// Finish a run already stopping whose stop never came back, as
    /// cancelled: the WebView's Force cancel.
    ForceCancel,
    /// Look through what a finished run left on its SSH host, bring files
    /// back and clean up: the Run review dialog.
    Review,
}

/// A run that is under way, as the WebView's card counts it: a turn may
/// be waiting on it.
pub fn going(status: &str) -> bool {
    matches!(status, "submitted" | "running" | "cancelling")
}

/// A run that has ended, one way or another.
pub fn ended(status: &str) -> bool {
    matches!(
        status,
        "succeeded" | "failed" | "cancelled" | "timed_out" | "lost"
    )
}

/// A call that submits a run, whose result names it.
pub fn submits(tool: &str) -> bool {
    matches!(
        tool,
        "run_in_context" | "wisp_run_in_context" | "transfer_between_contexts"
    )
}

/// A call that waits on a run already submitted.
pub fn watches(tool: &str) -> bool {
    matches!(tool, "monitor_run" | "wisp_monitor_run")
}

/// Whether the run is in the background: the host says so, or the user
/// just asked and the next snapshot has not said it yet.
pub fn backgrounded(run: &RunRecord, just_asked: bool) -> bool {
    going(&run.status) && (run.background_requested || just_asked)
}

/// What the card of `run` offers. As in the WebView: Move to background
/// while a conversation's run is going and not already moved; review of a
/// finished run on an SSH host whose workspace is still there. Cancel
/// and Force cancel follow the Runs tab.
pub fn actions(run: &RunRecord, backgrounded: bool) -> Vec<Action> {
    let mut offered = vec![Action::Ask];
    if going(&run.status) && !backgrounded && run.frame_id.is_some() {
        offered.push(Action::Background);
    }
    if crate::panel::can_cancel(&run.status) {
        offered.push(Action::Cancel);
    } else if crate::panel::can_force_cancel(run) {
        offered.push(Action::ForceCancel);
    }
    if ended(&run.status) && run.kind == "ssh_direct" && crate::panel::can_clean(run) {
        offered.push(Action::Review);
    }
    offered
}

/// The icon beside a run's state, coloured by its tone.
pub fn status_icon(status: &str) -> &'static str {
    match status {
        "submitted" | "running" | "cancelling" => "loader",
        "succeeded" => "circle-check",
        "cancelled" => "circle-minus",
        "paused" => "pause",
        "failed" | "timed_out" | "lost" => "circle-alert",
        _ => "circle",
    }
}

/// Where and how long a run ran, as the WebView's card says it: context,
/// kind and time so far, and while it goes on, its last heartbeat and its
/// time limit. Times are Unix seconds.
/// How long a run has run, or ran: from its start (or its creation) to its
/// end, or to now while it goes on.
pub fn elapsed(run: &RunRecord, now: i64) -> String {
    let started = run.started_at.unwrap_or(run.created_at);
    let until = run.ended_at.unwrap_or(now);
    crate::transfers::duration(until.saturating_sub(started).max(0) as u64)
}

pub fn meta(run: &RunRecord, now: i64) -> String {
    let elapsed = elapsed(run, now);
    let mut parts = vec![
        run.context_id.clone(),
        run.kind.clone(),
        fill(tr("Elapsed {}"), &[&elapsed]),
    ];
    if going(&run.status) {
        if let Some(polled) = run.last_polled_at {
            let age = crate::transfers::duration(now.saturating_sub(polled).max(0) as u64);
            parts.push(fill(tr("Heartbeat {} ago"), &[&age]));
        }
        if let Some(limit) = run.timeout_secs.filter(|seconds| *seconds > 0) {
            let limit = crate::transfers::duration(limit as u64);
            parts.push(fill(tr("Limit {}"), &[&limit]));
        }
    }
    parts.join(" · ")
}

/// The environment captured for this run, rather than the context's current
/// settings. Use the same flat metadata formatting as the legacy run card.
pub fn environment(run: &RunRecord) -> Option<String> {
    let pairs = wisp_dto::research_graph::metadata_pairs(&run.env_snapshot_json);
    (!pairs.is_empty()).then(|| {
        let text = pairs
            .into_iter()
            .map(|(key, value)| format!("{key}: {value}"))
            .collect::<Vec<_>>()
            .join("\n");
        crate::present::fenced(&text, "")
    })
}

/// A background run's in-window status, scoped independently of the system
/// notification preferences. An unrelated event must leave this window alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub run: String,
    pub text: String,
    pub status: String,
}

pub fn completion(
    event: &wisp_server::desktop::BackgroundRunEnded,
    project: Option<&str>,
    session: Option<&str>,
) -> Option<Completion> {
    if project != Some(event.project.as_str())
        || session != Some(event.session.as_str())
        || !ended(&event.status)
    {
        return None;
    }
    let title = crate::present::one_line(&event.title);
    let (_, text) = crate::notify::run_ended(
        &event.status,
        "",
        if title.trim().is_empty() {
            tr("Run")
        } else {
            &title
        },
    );
    Some(Completion {
        run: event.run.clone(),
        text,
        status: event.status.clone(),
    })
}

/// Which row draws each run's card, by row: one card per run. While a run
/// goes on, the card is under the call that waits on it (the last one),
/// or else the call that submitted it; once it has ended, it moves to the
/// call that submitted it, so an explicit `monitor_run` leaves no second
/// card. A run whose submitting call is not loaded keeps its card under
/// the call that watched it. The run's state is read from `runs`, the
/// conversation's run records, and else from the rows.
///
/// A call that submits a run and waits for it (`wait_for_completion`) names
/// its run only when it returns. While the turn runs, the conversation's
/// newest run that is going and that no row names yet is drawn under the
/// last such call still waiting, as the WebView draws a card for such a run
/// on its own, so it can be moved to the background from there.
pub fn placed<'a>(
    rows: &[Item],
    runs: impl IntoIterator<Item = &'a RunRecord>,
    turn_running: bool,
) -> HashMap<usize, String> {
    let runs: Vec<_> = runs.into_iter().collect();
    let mut submitted: HashMap<&str, usize> = HashMap::new();
    let mut watched: HashMap<&str, usize> = HashMap::new();
    let mut other: HashMap<&str, usize> = HashMap::new();
    let mut status: HashMap<&str, &str> = HashMap::new();
    let mut waiting = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(run) = &row.run else {
            if turn_running
                && row.role == "tool"
                && row.ok.is_none()
                && row.tool_name.as_deref().is_some_and(submits)
            {
                waiting.push(index);
            }
            continue;
        };
        let id = run.id.as_str();
        status.insert(id, run.status.as_str());
        match row.tool_name.as_deref() {
            Some(tool) if submits(tool) => {
                submitted.entry(id).or_insert(index);
            }
            Some(tool) if watches(tool) => {
                watched.insert(id, index);
            }
            _ => {
                other.entry(id).or_insert(index);
            }
        }
    }
    let mut cards = HashMap::new();
    for (&id, &from_rows) in &status {
        let now = runs
            .iter()
            .find(|run| run.id == id)
            .map_or(from_rows, |run| run.status.as_str());
        let (first, then) = if ended(now) {
            (&submitted, &watched)
        } else {
            (&watched, &submitted)
        };
        if let Some(row) = first
            .get(id)
            .or_else(|| then.get(id))
            .or_else(|| other.get(id))
        {
            cards.insert(*row, id.to_owned());
        }
    }
    let mut unnamed: Vec<&RunRecord> = runs
        .iter()
        .copied()
        .filter(|run| going(&run.status) && !status.contains_key(run.id.as_str()))
        .collect();
    unnamed.sort_by_key(|run| run.created_at);
    for (row, run) in waiting.into_iter().rev().zip(unnamed.into_iter().rev()) {
        cards.insert(row, run.id.clone());
    }
    cards
}

/// Where the card of a run that no loaded row names is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// Above the row, a message of yours sent after the run was made.
    Before(usize),
    /// Below the row, the last one: no message of yours came after it.
    After(usize),
}

impl Anchor {
    /// The row the card is drawn with.
    pub fn row(self) -> usize {
        match self {
            Anchor::Before(row) | Anchor::After(row) => row,
        }
    }
}

/// How long, in seconds, an ended run keeps a card of its own, as in the
/// WebView.
pub const JUST_ENDED: i64 = 60;

/// The conversation's runs whose card no row draws, each with where its
/// card goes, oldest first, as the WebView draws its standalone run cards
/// (`automatic_session_runs` in `ui/src/main.rs`): a run that is going, or
/// that ended within the last minute, and was not dismissed. Like the
/// WebView, a card is placed by when its run was made, before the first
/// message of yours sent after that, or else after the last row.
/// `on_rows` are the runs [`placed`] under rows; `now` is Unix seconds.
pub fn standalone<'a>(
    rows: &[Item],
    runs: &[RunRecord],
    on_rows: impl IntoIterator<Item = &'a String>,
    dismissed: &std::collections::HashSet<String>,
    now: i64,
) -> Vec<(Anchor, String)> {
    let Some(last) = rows.len().checked_sub(1) else {
        return Vec::new();
    };
    let on_rows: std::collections::HashSet<&str> =
        on_rows.into_iter().map(String::as_str).collect();
    let mut own: Vec<&RunRecord> = runs
        .iter()
        .filter(|run| !on_rows.contains(run.id.as_str()) && !dismissed.contains(&run.id))
        .filter(|run| {
            going(&run.status)
                || run
                    .ended_at
                    .is_some_and(|ended| now.saturating_sub(ended) <= JUST_ENDED)
        })
        .collect();
    own.sort_by_key(|run| run.created_at);
    own.into_iter()
        .map(|run| {
            let next = rows.iter().position(|row| {
                row.role == "user" && row.timestamp.is_some_and(|sent| run.created_at < sent)
            });
            let anchor = next.map_or(Anchor::After(last), Anchor::Before);
            (anchor, run.id.clone())
        })
        .collect()
}

/// What of a card changes its height, so the list measures its row again
/// when it changes.
pub fn shape(run: Option<&RunRecord>, backgrounded: bool, environment_open: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    backgrounded.hash(&mut hasher);
    environment_open.hash(&mut hasher);
    if let Some(run) = run {
        (
            &run.status,
            run.exit_code,
            run.cleaned_at.is_some(),
            run.cleanup_error.is_some(),
            run.last_poll_error.is_some(),
            run.remote_workdir.is_some(),
            run.stdout_tail.as_deref().map(str::len),
            run.stderr_tail.as_deref().map(str::len),
            &run.progress_json,
            &run.env_snapshot_json,
        )
            .hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(status: &str, kind: &str) -> RunRecord {
        serde_json::from_value(json!({
            "id": "r", "frame_id": "s", "context_id": "ssh:gpu", "title": "Align",
            "kind": kind, "status": status, "command": "bwa mem",
            "created_at": 100, "started_at": 100, "ended_at": null, "exit_code": null,
            "stdout_tail": null, "stderr_tail": null, "remote_workdir": "runs/r",
            "timeout_secs": null, "last_polled_at": null, "last_poll_error": null,
            "env_snapshot_json": "{}"
        }))
        .unwrap()
    }

    fn row(tool: &str, run: &str, status: &str) -> Item {
        serde_json::from_value(json!({
            "role": "tool", "text": "{}", "tool_name": tool,
            "run": {"id": run, "status": status, "owner_index": null, "needs_review": false}
        }))
        .unwrap()
    }

    fn text(role: &str) -> Item {
        serde_json::from_value(json!({"role": role, "text": "hello"})).unwrap()
    }

    #[test]
    fn historical_details_coalesce_retry_and_keep_the_last_successful_record() {
        let mut details = Details::default();
        let absent_shape = details.shape("r", 0);
        let ticket = details.begin("r", false).unwrap();
        assert_ne!(absent_shape, details.shape("r", 0));
        assert!(details.pending("r"));
        assert!(details.begin("r", true).is_none());
        assert!(details.finish("r", ticket, Err("temporarily unavailable".into())));
        assert!(!details.pending("r"));
        assert!(details.record("r").is_none());
        assert!(!details.refreshable("r"));
        assert!(details.begin("r", false).is_none());
        assert_eq!(details.error("r"), Some("temporarily unavailable"));
        let retry = details.begin("r", true).unwrap();
        assert!(details.finish("r", retry, Ok(run("running", "ssh_direct"))));
        assert!(details.refreshable("r"));
        assert!(details.error("r").is_none());
        let refresh = details.begin("r", true).unwrap();
        assert_eq!(details.record("r").unwrap().status, "running");
        assert!(details.finish("r", refresh, Err("read failed".into())));
        assert_eq!(details.record("r").unwrap().status, "running");
        assert!(!details.refreshable("r"));
        let retry = details.begin("r", true).unwrap();
        assert!(details.finish("r", retry, Ok(run("succeeded", "ssh_direct"))));
        assert!(!details.refreshable("r"));
        assert!(details.begin("r", false).is_none());
    }

    #[test]
    fn historical_details_reject_late_replies_and_wrong_runs() {
        let mut details = Details::default();
        let old = details.begin("r", false).unwrap();
        details.clear();
        let new = details.begin("r", false).unwrap();
        assert!(!details.finish("r", old, Ok(run("failed", "ssh_direct"))));
        assert!(details.pending("r"));
        assert!(details.record("r").is_none());
        let mut wrong = run("succeeded", "ssh_direct");
        wrong.id = "another-run".into();
        assert!(details.finish("r", new, Ok(wrong)));
        assert!(details.error("r").is_some());
        assert!(details.record("r").is_none());
        let retry = details.begin("r", true).unwrap();
        details.forget_recent(&[run("succeeded", "ssh_direct")]);
        assert!(!details.finish("r", retry, Ok(run("running", "ssh_direct"))));
        assert!(!details.pending("r"));
        assert!(details.begin("r", false).is_some());
    }

    #[test]
    fn reopening_a_historical_card_replaces_its_previous_refresh_timer() {
        let mut details = Details::default();
        let first = details.begin("r", false).unwrap();
        details.finish("r", first, Ok(run("running", "ssh_direct")));
        let reopened = details.begin("r", true).unwrap();
        details.finish("r", reopened, Ok(run("running", "ssh_direct")));
        assert!(details.refresh("r", first).is_none());
        let next = details.refresh("r", reopened).unwrap();
        assert!(details.refresh("r", reopened).is_none());
        details.finish("r", next, Ok(run("succeeded", "ssh_direct")));
        assert!(details.refresh("r", next).is_none());
    }

    #[test]
    fn historical_details_place_an_ended_run_using_its_saved_record() {
        let rows = vec![
            row("run_in_context", "r", "running"),
            row("monitor_run", "r", "running"),
        ];
        let mut details = Details::default();
        let ticket = details.begin("r", false).unwrap();
        let mut captured = run("succeeded", "ssh_direct");
        captured.env_snapshot_json = json!({"python": "3.12"}).to_string();
        captured.stdout_tail = Some("42 reads".into());
        details.finish("r", ticket, Ok(captured));
        assert_eq!(
            placed(&rows, details.records(), false),
            HashMap::from([(0, "r".into())])
        );
        assert!(
            environment(details.record("r").unwrap())
                .unwrap()
                .contains("python: 3.12")
        );
        assert_eq!(
            details.record("r").unwrap().stdout_tail.as_deref(),
            Some("42 reads")
        );
    }

    #[test]
    fn a_going_run_can_be_moved_to_the_background_once() {
        for status in ["submitted", "running", "cancelling"] {
            let going = run(status, "ssh_direct");
            assert!(
                actions(&going, false).contains(&Action::Background),
                "{status}"
            );
            assert!(
                !actions(&going, true).contains(&Action::Background),
                "{status}"
            );
            assert!(
                !actions(&going, false).contains(&Action::Review),
                "{status}"
            );
        }
        // Moving and cancelling are two actions, offered side by side.
        assert_eq!(
            actions(&run("running", "local_detached"), false),
            [Action::Ask, Action::Background, Action::Cancel]
        );
        // A stopping run can still be moved, and forced to an end when
        // its stop does not come back; a method search is never forced.
        assert_eq!(
            actions(&run("cancelling", "ssh_direct"), false),
            [Action::Ask, Action::Background, Action::ForceCancel]
        );
        assert_eq!(
            actions(&run("cancelling", "method_search"), false),
            [Action::Ask, Action::Background]
        );
        // Only a conversation's run goes to the background.
        let mut loose = run("running", "ssh_direct");
        loose.frame_id = None;
        assert!(!actions(&loose, false).contains(&Action::Background));
        // A paused or draft run is not waited on.
        for status in ["paused", "draft"] {
            assert_eq!(
                actions(&run(status, "ssh_direct"), false),
                [Action::Ask, Action::Cancel]
            );
        }
    }

    #[test]
    fn a_finished_run_on_a_host_offers_its_review_and_one_here_does_not() {
        for status in ["succeeded", "failed", "cancelled", "timed_out", "lost"] {
            let remote = run(status, "ssh_direct");
            let evidence = crate::papers::PendingEvidence::from_run(&remote);
            assert_eq!(evidence.kind, wisp_server::desktop::PaperSourceKind::Run);
            assert_eq!(evidence.id, remote.id);
            assert_eq!(evidence.name, remote.title);
            assert_eq!(
                actions(&remote, false),
                [Action::Ask, Action::Review],
                "{status}"
            );
            // Nothing to look through on this computer, after cleaning,
            // or without a workspace kept there.
            assert_eq!(
                actions(&run(status, "local_detached"), false),
                [Action::Ask]
            );
            let mut cleaned = remote.clone();
            cleaned.cleaned_at = Some(5);
            assert_eq!(actions(&cleaned, false), [Action::Ask]);
            let mut bare = remote.clone();
            bare.remote_workdir = None;
            assert_eq!(actions(&bare, false), [Action::Ask]);
            assert_eq!(actions(&run(status, "file_transfer"), false), [Action::Ask]);
        }
    }

    #[test]
    fn the_background_shows_only_while_the_run_goes_on() {
        let mut going = run("running", "ssh_direct");
        assert!(!backgrounded(&going, false));
        assert!(backgrounded(&going, true), "asked, not yet in a snapshot");
        going.background_requested = true;
        assert!(backgrounded(&going, false));
        let mut done = run("succeeded", "ssh_direct");
        done.background_requested = true;
        assert!(!backgrounded(&done, true));
    }

    #[test]
    fn each_state_has_its_own_icon_and_word() {
        let states = ["running", "succeeded", "failed", "cancelled", "paused"];
        let icons: std::collections::HashSet<_> = states.into_iter().map(status_icon).collect();
        assert_eq!(icons.len(), states.len());
        assert_eq!(status_icon("timed_out"), status_icon("lost"));
        assert_eq!(status_icon("submitted"), "loader");
        // The word for each, with a failed exit code, comes from the
        // wording the Runs tab uses.
        let (word, tone) = crate::present::run_state("failed", Some(2));
        assert_eq!(word, "failed · exit 2");
        assert_eq!(tone, crate::present::Tone::Danger);
        let (word, tone) = crate::present::run_state("succeeded", Some(0));
        assert_eq!(word, "succeeded");
        assert_eq!(tone, crate::present::Tone::Success);
    }

    #[test]
    fn the_meta_line_says_where_and_how_long() {
        let mut going = run("running", "ssh_direct");
        going.last_polled_at = Some(160);
        going.timeout_secs = Some(3600);
        assert_eq!(
            meta(&going, 165),
            "ssh:gpu · ssh_direct · Elapsed 1:05 · Heartbeat 0:05 ago · Limit 1:00:00"
        );
        // Once it has ended, its time stops and the heartbeat goes.
        going.status = "succeeded".into();
        going.ended_at = Some(130);
        assert_eq!(meta(&going, 999), "ssh:gpu · ssh_direct · Elapsed 0:30");
    }

    #[test]
    fn a_going_run_sits_under_its_wait_and_a_finished_one_under_its_submission() {
        let rows = vec![
            text("user"),
            row("run_in_context", "r", "running"),
            text("assistant"),
            row("monitor_run", "r", "running"),
            row("monitor_run", "r", "running"),
        ];
        // While it goes on: under the last wait, once.
        let going = [run("running", "ssh_direct")];
        assert_eq!(
            placed(&rows, &going, true),
            HashMap::from([(4, "r".to_owned())])
        );
        // Ended: back under its submission, no second card under the wait.
        let done = [run("succeeded", "ssh_direct")];
        assert_eq!(
            placed(&rows, &done, false),
            HashMap::from([(1, "r".to_owned())])
        );
        // The rows' state counts when the run's record is not there.
        assert_eq!(
            placed(&rows, &[], false),
            HashMap::from([(4, "r".to_owned())])
        );

        // Submitted to run on its own, with no wait: under its submission.
        let alone = vec![row("run_in_context", "a", "running")];
        assert_eq!(
            placed(&alone, &[], false),
            HashMap::from([(0, "a".to_owned())])
        );
        // Its submission not loaded: the finished card stays with its wait.
        let watched = vec![row("monitor_run", "w", "failed")];
        assert_eq!(
            placed(&watched, &[], false),
            HashMap::from([(0, "w".to_owned())])
        );

        // Two runs keep two cards.
        let both = vec![
            row("run_in_context", "a", "succeeded"),
            row("transfer_between_contexts", "b", "running"),
            row("monitor_run", "a", "succeeded"),
        ];
        assert_eq!(
            placed(&both, &[], false),
            HashMap::from([(0, "a".to_owned()), (1, "b".to_owned())])
        );
    }

    #[test]
    fn a_submission_still_waiting_shows_the_run_it_started() {
        let mut waiting: Item = serde_json::from_value(json!({
            "role": "tool", "text": "", "tool_name": "run_in_context"
        }))
        .unwrap();
        waiting.input = Some("{\"wait_for_completion\":true}".into());
        let rows = vec![
            text("user"),
            row("run_in_context", "old", "succeeded"),
            waiting,
        ];
        let mut older = run("running", "ssh_direct");
        older.id = "older".into();
        older.created_at = 50;
        let mut newest = run("running", "ssh_direct");
        newest.id = "new".into();
        let mut old = run("succeeded", "ssh_direct");
        old.id = "old".into();
        let runs = [older, newest, old];
        assert_eq!(
            placed(&rows, &runs, true),
            HashMap::from([(1, "old".to_owned()), (2, "new".to_owned())])
        );
        // Not once the turn is over: a call left without a result then
        // waits on nothing.
        assert_eq!(
            placed(&rows, &runs, false),
            HashMap::from([(1, "old".to_owned())])
        );
    }

    #[test]
    fn a_run_no_row_names_gets_its_own_card_where_it_was_made() {
        let sent = |at: i64| -> Item {
            serde_json::from_value(json!({"role": "user", "text": "go", "timestamp": at})).unwrap()
        };
        let made = |id: &str, status: &str, at: i64| {
            let mut made = run(status, "ssh_direct");
            made.id = id.into();
            made.created_at = at;
            made
        };
        let rows = vec![
            sent(100),
            text("assistant"),
            row("run_in_context", "named", "running"),
            sent(200),
            text("assistant"),
        ];
        let mut ended = made("ended", "succeeded", 150);
        ended.ended_at = Some(990);
        let mut long_ago = made("long-ago", "failed", 120);
        long_ago.ended_at = Some(900);
        let runs = [
            made("late", "running", 250),
            made("named", "running", 110),
            made("early", "submitted", 130),
            ended,
            long_ago,
            made("job", "cancelling", 50),
        ];
        let none = std::collections::HashSet::new();
        let on_rows = placed(&rows, &runs, false);
        assert_eq!(on_rows, HashMap::from([(2, "named".to_owned())]));
        // Oldest first: before the first message of yours sent after it was
        // made, or after the last row. One that ended over a minute ago,
        // and one a row names, have none.
        assert_eq!(
            standalone(&rows, &runs, on_rows.values(), &none, 1_000),
            [
                (Anchor::Before(0), "job".to_owned()),
                (Anchor::Before(3), "early".to_owned()),
                (Anchor::Before(3), "ended".to_owned()),
                (Anchor::After(4), "late".to_owned()),
            ]
        );
        // A dismissed card stays away; a minute on, the ended one goes too.
        let dismissed = std::collections::HashSet::from(["job".to_owned()]);
        assert_eq!(
            standalone(&rows, &runs, on_rows.values(), &dismissed, 1_051),
            [
                (Anchor::Before(3), "early".to_owned()),
                (Anchor::After(4), "late".to_owned()),
            ]
        );
        // A message not saved yet has no time, so it is not a place.
        let mut unsaved = rows.clone();
        unsaved[3].timestamp = None;
        assert_eq!(
            standalone(&unsaved, &runs[..1], [], &none, 1_000),
            [(Anchor::After(4), "late".to_owned())]
        );
        assert_eq!(
            standalone(&unsaved, &runs[2..3], [], &none, 1_000),
            [(Anchor::After(4), "early".to_owned())]
        );
        assert!(standalone(&[], &runs, [], &none, 1_000).is_empty());
        assert_eq!(Anchor::Before(3).row(), 3);
    }

    #[test]
    fn a_card_is_measured_again_when_what_it_shows_changes() {
        let going = run("running", "ssh_direct");
        let same = shape(Some(&going), false, false);
        assert_eq!(shape(Some(&going.clone()), false, false), same);
        assert_ne!(shape(Some(&going), true, false), same);
        assert_ne!(shape(Some(&going), false, true), same);
        let mut captured = going.clone();
        captured.env_snapshot_json = r#"{"context":{"kind":"ssh"}}"#.into();
        assert_ne!(shape(Some(&captured), false, false), same);
        let mut more = going.clone();
        more.stdout_tail = Some("line".into());
        assert_ne!(shape(Some(&more), false, false), same);
        let mut done = going.clone();
        done.status = "succeeded".into();
        assert_ne!(shape(Some(&done), false, false), same);
    }

    #[test]
    fn environment_shows_the_captured_values_as_literal_text_and_skips_old_empty_records() {
        let mut captured = run("succeeded", "ssh_direct");
        for empty in ["", "{}", "null", "[]", "broken json"] {
            captured.env_snapshot_json = empty.into();
            assert!(environment(&captured).is_none());
        }
        captured.env_snapshot_json = json!({
            "schema_version": 2,
            "context": {"id":"ssh:old-host", "config":{"workdir":"/研究"}},
            "description": "```\n[not a link](https://example.org)\n<script>not HTML</script>",
            "process": {"TZ":"Asia/Shanghai"},
        })
        .to_string();
        let shown = environment(&captured).unwrap();
        assert!(shown.starts_with("````\n") && shown.ends_with("\n````"));
        assert!(shown.contains("schema_version: 2"));
        let context = shown
            .lines()
            .find_map(|line| line.strip_prefix("context: "))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(context).unwrap(),
            json!({"id":"ssh:old-host", "config":{"workdir":"/研究"}})
        );
        assert!(shown.contains("[not a link](https://example.org)"));
        // Formatting an old run does not substitute today's execution target.
        captured.context_id = "local".into();
        assert_eq!(environment(&captured).unwrap(), shown);
    }

    #[test]
    fn run_completion_is_scoped_to_its_project_and_conversation_and_retains_end_state() {
        let mut event = wisp_server::desktop::BackgroundRunEnded {
            project: "project".into(),
            session: "session".into(),
            conversation: "Analysis".into(),
            run: "run".into(),
            title: "Align\nreads".into(),
            status: "succeeded".into(),
        };
        for (project, session) in [
            (None, None),
            (Some("other"), Some("session")),
            (Some("project"), Some("other")),
        ] {
            assert!(completion(&event, project, session).is_none());
        }
        for status in ["succeeded", "failed", "cancelled", "timed_out", "lost"] {
            event.status = status.into();
            let notice = completion(&event, Some("project"), Some("session")).unwrap();
            assert_eq!(notice.run, event.run);
            assert_eq!(notice.status, status);
            assert!(notice.text.contains("Align reads"));
            assert!(!notice.text.contains('\n'));
            assert_eq!(
                crate::present::run_state(&notice.status, None).1,
                match status {
                    "succeeded" => crate::present::Tone::Success,
                    "cancelled" => crate::present::Tone::Neutral,
                    _ => crate::present::Tone::Danger,
                }
            );
        }
        for status in ["running", "draft", "unknown"] {
            event.status = status.into();
            assert!(completion(&event, Some("project"), Some("session")).is_none());
        }
    }
}
