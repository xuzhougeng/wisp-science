//! Context health shared by native and legacy clients. No UI or host runtime.
use crate::{ContextEpochDto, ContextUsageSnapshot};

/// Same rounded percentage and strictly-above-90% band as the usage meter.
pub fn is_danger(used: usize, max: usize) -> bool {
    max > 0 && (used as u128 * 100 + max as u128 / 2) / max as u128 > 90
}

/// Session health thresholds (#1541). The usage percentage drops back after
/// every compaction, so it cannot tell whether compaction is still buying
/// room. Health looks at the compaction history on the head epoch's chain:
///
/// - Fewer than [`HEALTH_MIN_COMPACTIONS`] compactions never judge the freed
///   ratio, and the count alone never triggers anything: sessions that
///   monitor long runs compact often and legitimately.
/// - `SplitSoon` when the latest compaction freed less than
///   [`HEALTH_SPLIT_SOON_FREED`] of its window, or freed less than
///   [`HEALTH_SPLIT_SOON_DROP`] of what the previous one freed while staying
///   under [`HEALTH_HEALTHY_FREED`] (a fold that still frees half the window
///   is healthy however it compares).
/// - `SplitNow` when the last two compactions both freed less than
///   [`HEALTH_SPLIT_NOW_FREED`], when the window is in the danger band after
///   at least one compaction, or when a `SplitSoon` session's conversation
///   already takes [`HEALTH_SPLIT_NOW_CONVERSATION_SHARE`] of the window (the
///   residue left by folding is itself filling the window).
///
/// The freed ratio of one compaction is `(before - after) / before`.
pub const HEALTH_MIN_COMPACTIONS: usize = 2;
pub const HEALTH_SPLIT_SOON_FREED: f64 = 0.25;
pub const HEALTH_SPLIT_SOON_DROP: f64 = 0.5;
pub const HEALTH_HEALTHY_FREED: f64 = 0.5;
pub const HEALTH_SPLIT_NOW_FREED: f64 = 0.15;
pub const HEALTH_SPLIT_NOW_CONVERSATION_SHARE: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionHealth {
    Ok,
    SplitSoon,
    SplitNow,
}

impl SessionHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::SplitSoon => "split-soon",
            Self::SplitNow => "split-now",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionHealthReport {
    pub level: SessionHealth,
    /// Compactions on the head epoch's parent chain (undone epochs excluded).
    pub compactions: usize,
    /// Freed ratio of the latest compaction, when its token counts are known.
    pub latest_freed: Option<f64>,
}

fn freed_ratio(epoch: &ContextEpochDto) -> Option<f64> {
    (epoch.before_tokens > 0).then(|| {
        epoch.before_tokens.saturating_sub(epoch.after_tokens) as f64 / epoch.before_tokens as f64
    })
}

/// Epochs from the head back to the root, newest first. Undone epochs and
/// sibling branches are not on the chain, so they do not count.
fn head_epoch_chain(head_epoch: u64, epochs: &[ContextEpochDto]) -> Vec<&ContextEpochDto> {
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor = head_epoch;
    while cursor != 0 && seen.insert(cursor) {
        let Some(row) = epochs.iter().find(|row| row.epoch == cursor) else {
            break;
        };
        // A new discussion starts a fresh context; repair epochs do not
        // measure compaction effectiveness but still link to their parent.
        if row.strategy == crate::NEW_DISCUSSION_STRATEGY {
            break;
        }
        if row.strategy != "recovery" {
            chain.push(row);
        }
        cursor = row.parent_epoch;
    }
    chain
}

pub fn session_health(
    head_epoch: u64,
    epochs: &[ContextEpochDto],
    snapshot: &ContextUsageSnapshot,
) -> SessionHealthReport {
    let chain = head_epoch_chain(head_epoch, epochs);
    let compactions = chain.len();
    let latest_freed = chain.first().and_then(|row| freed_ratio(row));
    let previous_freed = chain.get(1).and_then(|row| freed_ratio(row));
    let report = |level| SessionHealthReport {
        level,
        compactions,
        latest_freed,
    };
    if compactions == 0 {
        return report(SessionHealth::Ok);
    }
    if is_danger(snapshot.used, snapshot.max) {
        return report(SessionHealth::SplitNow);
    }
    if compactions < HEALTH_MIN_COMPACTIONS {
        return report(SessionHealth::Ok);
    }
    let Some(latest) = latest_freed else {
        return report(SessionHealth::Ok);
    };
    if previous_freed.is_some_and(|previous| {
        latest < HEALTH_SPLIT_NOW_FREED && previous < HEALTH_SPLIT_NOW_FREED
    }) {
        return report(SessionHealth::SplitNow);
    }
    let diminishing = latest < HEALTH_SPLIT_SOON_FREED
        || previous_freed.is_some_and(|previous| {
            latest < HEALTH_HEALTHY_FREED && latest < previous * HEALTH_SPLIT_SOON_DROP
        });
    if !diminishing {
        return report(SessionHealth::Ok);
    }
    let conversation_share = snapshot
        .breakdown
        .filter(|_| snapshot.max > 0)
        .map(|usage| usage.conversation as f64 / snapshot.max as f64);
    if conversation_share.is_some_and(|share| share >= HEALTH_SPLIT_NOW_CONVERSATION_SHARE) {
        report(SessionHealth::SplitNow)
    } else {
        report(SessionHealth::SplitSoon)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContextUsage;

    #[test]
    fn danger_uses_the_rounded_meter_band_and_handles_unknown_or_large_windows() {
        assert!(!is_danger(904, 1_000));
        assert!(is_danger(905, 1_000));
        assert!(!is_danger(1_000, 0));
        assert!(is_danger(usize::MAX, usize::MAX));
        assert!(is_danger(usize::MAX, 1));
    }

    #[test]
    fn repairs_are_skipped_and_new_discussions_reset_health() {
        let mut epochs = chain(&[(1_000, 900), (1_000, 880), (0, 0), (0, 0), (1_000, 200)]);
        epochs[2].strategy = "recovery".into();
        let report = session_health(3, &epochs, &usage(200, None));
        assert_eq!(report.compactions, 2);
        assert_eq!(report.level, SessionHealth::SplitNow);
        epochs[3].strategy = crate::NEW_DISCUSSION_STRATEGY.into();
        let fresh = session_health(4, &epochs, &usage(200, None));
        assert_eq!(fresh.compactions, 0);
        assert_eq!(fresh.latest_freed, None);
        let next = session_health(5, &epochs, &usage(200, None));
        assert_eq!(next.compactions, 1);
        assert_eq!(next.level, SessionHealth::Ok);
    }

    #[test]
    fn unknown_counts_and_incomplete_or_cyclic_lineage_are_bounded() {
        let mut epochs = chain(&[(1_000, 900), (0, 0)]);
        let report = session_health(2, &epochs, &usage(200, None));
        assert_eq!(report.level, SessionHealth::Ok);
        assert_eq!(report.latest_freed, None);
        epochs[1].parent_epoch = 99;
        assert_eq!(session_health(2, &epochs, &usage(200, None)).compactions, 1);
        epochs[1].parent_epoch = 2;
        assert_eq!(session_health(2, &epochs, &usage(200, None)).compactions, 1);
        epochs[1].strategy = "recovery".into();
        assert_eq!(session_health(2, &epochs, &usage(200, None)).compactions, 0);
        epochs[0].after_tokens = 2_000;
        assert_eq!(
            session_health(1, &epochs, &usage(200, None)).latest_freed,
            Some(0.)
        );
    }

    /// A linear chain of compactions, oldest first, as `(before, after)`.
    fn chain(folds: &[(u64, u64)]) -> Vec<ContextEpochDto> {
        folds
            .iter()
            .enumerate()
            .map(|(index, &(before_tokens, after_tokens))| ContextEpochDto {
                epoch: index as u64 + 1,
                parent_epoch: index as u64,
                strategy: "auto".into(),
                kind: "semantic".into(),
                before_tokens,
                after_tokens,
                initial_head_seq: 0,
                first_kept_seq: None,
                checkpoint_seq: None,
                ui_event_seq: None,
                has_new_turns: false,
            })
            .collect()
    }

    fn usage(used: usize, conversation: Option<usize>) -> ContextUsageSnapshot {
        ContextUsageSnapshot {
            used,
            max: 1_000,
            breakdown: conversation.map(|conversation| ContextUsage {
                conversation,
                ..ContextUsage::default()
            }),
            estimated: false,
        }
    }

    fn level(folds: &[(u64, u64)], snapshot: &ContextUsageSnapshot) -> SessionHealth {
        session_health(folds.len() as u64, &chain(folds), snapshot).level
    }

    #[test]
    fn health_is_ok_and_silent_without_compaction() {
        let report = session_health(0, &[], &usage(950, None));
        assert_eq!(report.level, SessionHealth::Ok);
        assert_eq!(report.compactions, 0);
    }

    #[test]
    fn one_compaction_is_ok_unless_the_window_is_full_again() {
        assert_eq!(level(&[(1_000, 950)], &usage(200, None)), SessionHealth::Ok);
        assert_eq!(
            level(&[(1_000, 200)], &usage(950, None)),
            SessionHealth::SplitNow
        );
    }

    #[test]
    fn diminishing_freed_ratios_recommend_a_split() {
        // 80% then 20%: the latest is under the split-soon floor.
        assert_eq!(
            level(&[(1_000, 200), (1_000, 800)], &usage(200, None)),
            SessionHealth::SplitSoon
        );
        // 80% then 35%: above the floor but less than half the previous one.
        assert_eq!(
            level(&[(1_000, 200), (1_000, 650)], &usage(200, None)),
            SessionHealth::SplitSoon
        );
        // Both of the last two under 15%.
        assert_eq!(
            level(
                &[(1_000, 200), (1_000, 900), (1_000, 880)],
                &usage(200, None)
            ),
            SessionHealth::SplitNow
        );
        // Diminishing, and the conversation residue already fills half the window.
        assert_eq!(
            level(&[(1_000, 200), (1_000, 800)], &usage(600, Some(500))),
            SessionHealth::SplitNow
        );
    }

    #[test]
    fn run_monitoring_with_many_healthy_compactions_stays_ok() {
        let folds = vec![(1_000, 280); 12];
        assert_eq!(level(&folds, &usage(300, Some(250))), SessionHealth::Ok);
        // A fold that still frees half the window is healthy even after a better one.
        assert_eq!(
            level(&[(1_000, 100), (1_000, 450)], &usage(300, None)),
            SessionHealth::Ok
        );
    }

    #[test]
    fn undone_epochs_off_the_head_chain_do_not_count() {
        let mut epochs = chain(&[(1_000, 200), (1_000, 900)]);
        // Epoch 2 was undone and epoch 3 forked from epoch 1 instead.
        let fork = ContextEpochDto {
            epoch: 3,
            parent_epoch: 1,
            before_tokens: 1_000,
            after_tokens: 250,
            ..epochs[0].clone()
        };
        epochs.push(fork);
        let report = session_health(3, &epochs, &usage(200, None));
        assert_eq!(report.compactions, 2);
        assert_eq!(report.level, SessionHealth::Ok);
    }
}
