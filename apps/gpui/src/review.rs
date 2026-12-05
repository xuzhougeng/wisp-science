//! A review of the open conversation, as its dialog words it. The host
//! asks the model and reads the report; this only says what it found.
use crate::i18n::tr;
use wisp_server::desktop::{Review, ReviewFinding, ReviewOutcome};

use crate::present::Tone;

/// A manual review belongs to one opening and one selection generation.
/// Session ids alone cannot distinguish closing/reopening or A → B → A.
#[derive(Default)]
pub struct Request {
    generation: u64,
    selection: Option<crate::state::Selection>,
}

impl Request {
    pub fn begin(&mut self, selection: crate::state::Selection) -> u64 {
        self.invalidate();
        self.selection = Some(selection);
        self.generation
    }

    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.selection = None;
    }

    pub fn accepts(&self, ticket: u64, selection: &crate::state::Selection, open: bool) -> bool {
        open && ticket == self.generation && self.selection.as_ref() == Some(selection)
    }
}

/// Each window starts from the live cursor it first observed, so reopening
/// an application never replays past transitions as if they just happened.
#[derive(Default)]
pub struct LiveTransitions {
    baselines: std::collections::HashMap<String, (String, u64)>,
}

impl LiveTransitions {
    /// Returns true when older loaded pages belong to a previous host lifetime.
    pub fn observe(&mut self, snapshot: &wisp_dto::native_conversations::Snapshot) -> bool {
        let Some(cursor) = snapshot.review_transition_cursor else {
            return false;
        };
        let baseline = self
            .baselines
            .entry(snapshot.session_id.clone())
            .or_insert_with(|| (snapshot.epoch.clone(), cursor));
        if baseline.0 != snapshot.epoch {
            *baseline = (snapshot.epoch.clone(), cursor);
            return true;
        }
        false
    }

    pub fn visible(&self, session: &str, item: &wisp_dto::native_conversations::Item) -> bool {
        if item.role != "review_transition" {
            return true;
        }
        let Some(row) = transition(item) else {
            return false;
        };
        self.baselines
            .get(session)
            .is_some_and(|(_, baseline)| row.id > *baseline)
    }

    pub fn filtered<'a>(
        &self,
        session: &str,
        rows: &'a [wisp_dto::native_conversations::Item],
    ) -> std::borrow::Cow<'a, [wisp_dto::native_conversations::Item]> {
        if rows.iter().all(|row| self.visible(session, row)) {
            std::borrow::Cow::Borrowed(rows)
        } else {
            std::borrow::Cow::Owned(
                rows.iter()
                    .filter(|row| self.visible(session, row))
                    .cloned()
                    .collect(),
            )
        }
    }
}

pub fn transition(
    item: &wisp_dto::native_conversations::Item,
) -> Option<wisp_dto::native_conversations::ReviewTransition> {
    (item.role == "review_transition")
        .then(|| serde_json::from_str(&item.text).ok())
        .flatten()
}

pub fn transition_line(phase: wisp_dto::ReviewTransitionPhase) -> (&'static str, &'static str) {
    use wisp_dto::ReviewTransitionPhase::*;
    match phase {
        Reviewing => (
            "review",
            tr("Wisp Science nudged Reviewer: please check this response"),
        ),
        Correcting => (
            "undo",
            tr("Reviewer nudged Wisp Science: findings found, please revise"),
        ),
        Passed => (
            "check",
            tr("Reviewer nudged Wisp Science: no issues found, please continue"),
        ),
    }
}

/// Where a review stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    /// The reviewer is reading the conversation.
    Reading,
    /// There is no report, and why.
    Failed(String),
    Done(Review),
}

/// What is said while the reviewer reads, in the WebView's words for it:
/// a title and the line under it. The bar above the composer says it while
/// the review of the latest turn runs, and the review dialog while the
/// review asked for runs; each is the only place it is said.
pub fn reading() -> (&'static str, &'static str) {
    (
        tr("Reviewer is checking the margins…"),
        tr("Red pen uncapped; claims are looking nervous"),
    )
}

/// The line above the composer about the review that followed the latest
/// turn, and whether there is a report to open.
pub fn banner(outcome: &ReviewOutcome) -> (String, Tone, bool) {
    match outcome {
        ReviewOutcome::Reading => (reading().0.into(), Tone::Neutral, false),
        ReviewOutcome::Failed(problem) => (
            crate::i18n::fill(
                tr("The answer was not reviewed: {}"),
                &[&crate::i18n::host(problem)],
            ),
            Tone::Attention,
            false,
        ),
        ReviewOutcome::Done(found) => {
            let (said, tone) = outcome_of(found);
            (
                crate::i18n::fill(tr("Review: {}"), &[&said]),
                tone,
                !found.findings.is_empty(),
            )
        }
    }
}

/// The line under the title once the report is in.
pub fn outcome(review: &Review) -> (String, Tone) {
    outcome_of(review)
}

fn outcome_of(review: &Review) -> (String, Tone) {
    let failed = review
        .findings
        .iter()
        .filter(|finding| finding.verdict == "fail")
        .count();
    let warned = review.findings.len() - failed;
    match (failed, warned) {
        (0, 0) => (
            tr("No problems found in what was checked.").into(),
            Tone::Success,
        ),
        (0, warned) => (
            crate::i18n::fill(tr("{} to look at."), &[&things(warned)]),
            Tone::Attention,
        ),
        (failed, 0) => (
            crate::i18n::fill(tr("{} to correct."), &[&problems(failed)]),
            Tone::Danger,
        ),
        (failed, warned) => (
            crate::i18n::fill(
                tr("{} to correct, {} to look at."),
                &[&problems(failed), &things(warned)],
            ),
            Tone::Danger,
        ),
    }
}

fn things(count: usize) -> String {
    match count {
        1 => tr("1 thing").into(),
        n => crate::i18n::fill(tr("{} things"), &[&n]),
    }
}

fn problems(count: usize) -> String {
    match count {
        1 => tr("1 problem").into(),
        n => crate::i18n::fill(tr("{} problems"), &[&n]),
    }
}

/// A finding's heading: how sure the reviewer is and how much it matters.
pub fn finding_heading(finding: &ReviewFinding) -> (String, Tone) {
    let (kind, tone) = match finding.verdict.as_str() {
        "fail" => (tr("Wrong"), Tone::Danger),
        _ => (tr("Doubtful"), Tone::Attention),
    };
    let weight = match finding.severity.as_str() {
        "high" => tr("matters a lot"),
        "medium" => tr("matters"),
        _ => tr("minor"),
    };
    (format!("{kind} · {weight}"), tone)
}

/// The composer's text once the correction is put in it: after whatever
/// was already being written, which is kept, and never twice.
pub fn with_correction(typed: &str, review: &Review) -> String {
    let correction = review.correction();
    let typed = typed.trim();
    if typed.is_empty() || typed.ends_with(&correction) {
        return if typed.is_empty() {
            correction
        } else {
            typed.to_owned()
        };
    }
    format!("{typed}\n\n{correction}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_reviews_belong_to_their_opening_and_selection_generation() {
        use crate::{
            layers::{EscapeStack, Layer},
            state::WorkspaceState,
        };
        let mut state = WorkspaceState::default();
        state.select(Some("p".into()), Some("a".into()));
        let mut request = Request::default();
        let mut layers = EscapeStack::default();
        layers.open(Layer::Settings);
        layers.open(Layer::Review);
        let old = request.begin(state.selection());
        assert!(request.accepts(old, &state.selection(), layers.contains(Layer::Review)));
        // Escape is pressed immediately, without focusing the review dialog.
        assert_eq!(layers.dismiss_top(), Some(Layer::Review));
        request.invalidate();
        assert!(layers.contains(Layer::Settings));
        assert!(!request.accepts(old, &state.selection(), false));
        layers.open(Layer::Review);
        let reopened = request.begin(state.selection());
        assert!(!request.accepts(old, &state.selection(), true));
        assert!(request.accepts(reopened, &state.selection(), true));
        // A new turn review replaces even an in-flight review of the same chat.
        let newer = request.begin(state.selection());
        assert!(!request.accepts(reopened, &state.selection(), true));
        state.select(Some("p".into()), Some("b".into()));
        state.select(Some("p".into()), Some("a".into()));
        assert!(!request.accepts(newer, &state.selection(), true));
        let current = request.begin(state.selection());
        assert!(request.accepts(current, &state.selection(), true));
        request.invalidate(); // Showing a saved report replaces the request.
        assert!(!request.accepts(current, &state.selection(), true));
    }

    #[test]
    fn live_rows_use_a_window_baseline_without_replaying_other_sessions_or_restarts() {
        use wisp_dto::native_conversations::{Item, Snapshot};
        let mut snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "schema":"wisp.native.conversations.v1", "epoch":"host-1", "sequence":1,
            "project_id":"p", "session_id":"s", "items":[], "running":false,
            "stopping":false, "read_only":false, "model_id":"m", "approvals":[],
            "review_transition_cursor":2
        }))
        .unwrap();
        let row = |id| -> Item {
            serde_json::from_value(serde_json::json!({
            "role":"review_transition", "text": serde_json::json!({"id":id, "after_seq":10, "phase":"reviewing", "model":null}).to_string()
        })).unwrap()
        };
        let mut live = LiveTransitions::default();
        live.observe(&snapshot);
        assert!(!live.visible("s", &row(2)));
        snapshot.review_transition_cursor = Some(4);
        live.observe(&snapshot);
        assert!(live.visible("s", &row(3)));
        assert_eq!(
            live.filtered("s", &[row(1), row(2), row(3), row(4)]).len(),
            2
        );
        let rows = [row(3), row(4)];
        assert!(matches!(
            live.filtered("s", &rows),
            std::borrow::Cow::Borrowed(_)
        ));
        snapshot.session_id = "other".into();
        live.observe(&snapshot);
        assert!(!live.visible("other", &row(4)));
        assert!(live.visible("s", &row(4)));
        let mut reopened = LiveTransitions::default();
        snapshot.session_id = "s".into();
        reopened.observe(&snapshot);
        assert!(!reopened.visible("s", &row(4)));
        snapshot.epoch = "host-2".into();
        snapshot.review_transition_cursor = Some(0);
        assert!(live.observe(&snapshot));
        assert!(!live.observe(&snapshot));
        assert!(live.visible("s", &row(1)));
        let mut malformed = row(5);
        malformed.text = "invalid".into();
        assert!(!live.visible("s", &malformed));
        malformed.role = "assistant".into();
        assert!(live.visible("s", &malformed));
    }

    #[test]
    fn transition_labels_distinguish_reviewing_correcting_and_passing() {
        use wisp_dto::ReviewTransitionPhase::*;
        assert!(transition_line(Reviewing).1.contains("please check"));
        assert!(transition_line(Correcting).1.contains("please revise"));
        assert!(transition_line(Passed).1.contains("no issues found"));
        assert_ne!(transition_line(Reviewing).0, transition_line(Correcting).0);
    }

    fn finding(verdict: &str, severity: &str) -> ReviewFinding {
        ReviewFinding {
            claim: "100 reads".into(),
            evidence: "wc printed 400".into(),
            fix: "Say 400 lines".into(),
            verdict: verdict.into(),
            severity: severity.into(),
        }
    }

    fn review(findings: Vec<ReviewFinding>) -> Review {
        Review {
            summary: "Checked the counts.".into(),
            findings,
            model: "m-1".into(),
        }
    }

    #[test]
    fn the_outcome_counts_what_is_wrong_and_what_is_doubtful() {
        assert_eq!(
            outcome(&review(vec![])),
            (
                "No problems found in what was checked.".into(),
                Tone::Success
            )
        );
        assert_eq!(
            outcome(&review(vec![finding("warn", "low")])),
            ("1 thing to look at.".into(), Tone::Attention)
        );
        assert_eq!(
            outcome(&review(vec![
                finding("fail", "high"),
                finding("fail", "low")
            ])),
            ("2 problems to correct.".into(), Tone::Danger)
        );
        assert_eq!(
            outcome(&review(vec![
                finding("fail", "high"),
                finding("warn", "low"),
                finding("warn", "low")
            ])),
            (
                "1 problem to correct, 2 things to look at.".into(),
                Tone::Danger
            )
        );
    }

    #[test]
    fn the_banner_says_where_the_review_of_the_latest_turn_stands() {
        assert_eq!(
            banner(&ReviewOutcome::Reading),
            (
                "Reviewer is checking the margins…".into(),
                Tone::Neutral,
                false
            )
        );
        assert_eq!(reading().1, "Red pen uncapped; claims are looking nervous");
        assert_eq!(
            banner(&ReviewOutcome::Failed("no report".into())),
            (
                "The answer was not reviewed: no report".into(),
                Tone::Attention,
                false
            )
        );
        // Nothing found: said, with nothing to open.
        assert_eq!(
            banner(&ReviewOutcome::Done(review(vec![]))),
            (
                "Review: No problems found in what was checked.".into(),
                Tone::Success,
                false
            )
        );
        assert_eq!(
            banner(&ReviewOutcome::Done(review(vec![finding("fail", "high")]))),
            ("Review: 1 problem to correct.".into(), Tone::Danger, true)
        );
    }

    #[test]
    fn a_finding_is_headed_by_how_sure_and_how_much() {
        assert_eq!(
            finding_heading(&finding("fail", "high")),
            ("Wrong · matters a lot".into(), Tone::Danger)
        );
        assert_eq!(
            finding_heading(&finding("warn", "medium")),
            ("Doubtful · matters".into(), Tone::Attention)
        );
        // Anything else the reviewer wrote reads as the mildest.
        assert_eq!(
            finding_heading(&finding("", "")),
            ("Doubtful · minor".into(), Tone::Attention)
        );
    }

    #[test]
    fn the_correction_follows_what_was_typed_and_is_added_once() {
        let found = review(vec![finding("fail", "high")]);
        let alone = with_correction("  ", &found);
        assert_eq!(alone, found.correction());
        let after = with_correction("Keep the table. ", &found);
        assert_eq!(after, format!("Keep the table.\n\n{}", found.correction()));
        assert_eq!(with_correction(&after, &found), after);
        assert_eq!(with_correction(&alone, &found), alone);
    }
}
