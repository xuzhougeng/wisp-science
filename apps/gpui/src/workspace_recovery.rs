//! Recover conversations from a workspace: the dialog's states and its
//! words, without a window. A folder is chosen, read (`Reading`), what it
//! would bring back and leave behind is shown (`Preview`), the user
//! confirms (`Recovering`) and sees what came (`Done`). The host does the
//! work (`wisp_server::desktop::Server::preview_workspace_recovery` and
//! `recover_workspace`); a reply from an earlier opening or folder is
//! dropped by its ticket.
use std::path::PathBuf;

use crate::i18n::{fill, tr};
use wisp_dto::{
    WorkspaceRecoveryScan, WorkspaceRecoverySkip, WorkspaceRecoverySkipReason as Reason,
    WorkspaceSessionRecoveryResult,
};

/// Where the dialog is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    /// No folder read yet.
    #[default]
    Choosing,
    /// The chosen folder is being read.
    Reading,
    /// What the folder would bring back, waiting for the user.
    Preview(WorkspaceRecoveryScan),
    /// Saving what the preview showed.
    Recovering(WorkspaceRecoveryScan),
    /// What came, with the preview it came from.
    Done(WorkspaceRecoveryScan, WorkspaceSessionRecoveryResult),
}

/// The dialog's state.
#[derive(Debug, Default)]
pub struct Recovery {
    pub stage: Stage,
    /// The folder chosen, as the system's dialog gave it.
    pub folder: Option<PathBuf>,
    pub error: Option<String>,
    /// Bumped at every new step and on closing, so a late reply is dropped.
    ticket: u64,
}

impl Recovery {
    /// Starts reading `folder`; the reply must bring back the ticket.
    pub fn read(&mut self, folder: PathBuf) -> u64 {
        self.ticket += 1;
        self.folder = Some(folder);
        self.stage = Stage::Reading;
        self.error = None;
        self.ticket
    }

    /// The folder was read. Returns the name to suggest for the project
    /// when the preview is shown; nothing for a stale reply or a refusal,
    /// which leaves the dialog asking for a folder, saying why.
    pub fn read_finished(
        &mut self,
        ticket: u64,
        result: Result<WorkspaceRecoveryScan, String>,
    ) -> Option<String> {
        if ticket != self.ticket || self.stage != Stage::Reading {
            return None;
        }
        match result {
            Ok(scan) => {
                let name = scan.summary.suggested_name.clone();
                self.stage = Stage::Preview(scan);
                Some(name)
            }
            Err(error) => {
                self.stage = Stage::Choosing;
                self.error = Some(error);
                None
            }
        }
    }

    /// Whether Recover can be pressed with `name` typed.
    pub fn can_recover(&self, name: &str) -> bool {
        matches!(&self.stage, Stage::Preview(scan) if !scan.sessions.is_empty())
            && !name.trim().is_empty()
    }

    /// Starts recovering what the preview showed; gives the folder and the
    /// ticket, or nothing when there is nothing to recover.
    pub fn start(&mut self, name: &str) -> Option<(PathBuf, u64)> {
        if !self.can_recover(name) {
            return None;
        }
        let Stage::Preview(scan) = std::mem::take(&mut self.stage) else {
            return None;
        };
        let folder = PathBuf::from(&scan.summary.workspace_dir);
        self.stage = Stage::Recovering(scan);
        self.error = None;
        self.ticket += 1;
        Some((folder, self.ticket))
    }

    /// The recovery finished. A refusal goes back to the preview, saying
    /// why. Returns whether the reply was this dialog's.
    pub fn recovery_finished(
        &mut self,
        ticket: u64,
        result: Result<WorkspaceSessionRecoveryResult, String>,
    ) -> bool {
        if ticket != self.ticket {
            return false;
        }
        let Stage::Recovering(scan) = std::mem::take(&mut self.stage) else {
            return false;
        };
        match result {
            Ok(done) => self.stage = Stage::Done(scan, done),
            Err(error) => {
                self.stage = Stage::Preview(scan);
                self.error = Some(error);
            }
        }
        true
    }

    /// A read or a recovery is under way.
    pub fn busy(&self) -> bool {
        matches!(self.stage, Stage::Reading | Stage::Recovering(_))
    }

    /// Whether the dialog must stay open: a recovery under way is not
    /// walked away from, by Escape or a click beside it.
    pub fn holds(&self) -> bool {
        matches!(self.stage, Stage::Recovering(_))
    }

    /// The preview shown, in any stage that has one.
    pub fn scan(&self) -> Option<&WorkspaceRecoveryScan> {
        match &self.stage {
            Stage::Preview(scan) | Stage::Recovering(scan) | Stage::Done(scan, _) => Some(scan),
            Stage::Choosing | Stage::Reading => None,
        }
    }

    /// The project a finished recovery made.
    pub fn recovered(&self) -> Option<&WorkspaceSessionRecoveryResult> {
        match &self.stage {
            Stage::Done(_, done) => Some(done),
            _ => None,
        }
    }

    /// Back to the start, dropping any reply still to come.
    pub fn close(&mut self) {
        let ticket = self.ticket + 1;
        *self = Self::default();
        self.ticket = ticket;
    }
}

/// Why an archive is left behind, in words.
pub fn reason(reason: Reason) -> &'static str {
    match reason {
        Reason::Unreadable => tr("Not a readable file (a link, a folder, empty or over 50 MiB)"),
        Reason::Damaged => tr("Damaged: not an archive of messages"),
        Reason::UnsupportedVersion => {
            tr("Written by a newer Wisp, in a form this one does not read")
        }
        Reason::NoUserMessage => tr("Has no message from you"),
        Reason::Duplicate => tr("An earlier copy of {}, which comes instead"),
        Reason::AlreadyPresent => tr("Already in the project {}"),
    }
}

/// One archive left behind, as its line under Left behind says it.
pub fn skip_line(skip: &WorkspaceRecoverySkip) -> String {
    let file = file_name(&skip.source_path);
    let why = match (skip.reason, skip.detail.as_deref()) {
        (Reason::Duplicate, Some(kept)) => fill(reason(skip.reason), &[&file_name(kept)]),
        (Reason::AlreadyPresent, Some(project)) => fill(reason(skip.reason), &[&project]),
        (Reason::Duplicate, None) => tr("An earlier copy of another archive").to_owned(),
        (Reason::AlreadyPresent, None) => tr("Already in a project here").to_owned(),
        (other, _) => reason(other).to_owned(),
    };
    format!("{file} · {why}")
}

/// The file's name, without `.wisp/history/`.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// What the preview would bring back, counted: conversations and messages,
/// and the days they span.
pub fn summary(scan: &WorkspaceRecoveryScan) -> String {
    let counts = fill(
        tr("{} conversations, {} messages"),
        &[
            &scan.summary.recoverable_session_count,
            &scan.summary.message_count,
        ],
    );
    match (
        scan.summary.earliest_message_at.and_then(date),
        scan.summary.latest_message_at.and_then(date),
    ) {
        (Some(first), Some(last)) if first == last => format!("{counts} · {first}"),
        (Some(first), Some(last)) => format!("{counts} · {first} – {last}"),
        _ => counts,
    }
}

/// How the recovery went.
pub fn outcome(done: &WorkspaceSessionRecoveryResult) -> String {
    fill(
        tr("Recovered {} conversations, {} messages, into the project {}."),
        &[
            &done.recovered_session_count,
            &done.message_count,
            &done.project_name,
        ],
    )
}

/// The local date of a Unix time, `2026-12-06`; nothing for none.
pub fn date(at: i64) -> Option<String> {
    use chrono::{Local, TimeZone};
    (at > 0)
        .then(|| Local.timestamp_opt(at, 0).single())
        .flatten()
        .map(|time| time.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_dto::{WorkspaceRecoverySession, WorkspaceSessionRecoveryPreview};

    fn scan(sessions: usize) -> WorkspaceRecoveryScan {
        WorkspaceRecoveryScan {
            summary: WorkspaceSessionRecoveryPreview {
                workspace_dir: "/w/study".into(),
                suggested_name: "Study".into(),
                archive_count: sessions + 1,
                valid_archive_count: sessions,
                recoverable_session_count: sessions,
                message_count: sessions * 2,
                invalid_archive_count: 1,
                duplicate_archive_count: 0,
                earliest_message_at: (sessions > 0).then_some(1_700_000_000),
                latest_message_at: (sessions > 0).then_some(1_700_000_000),
            },
            sessions: (0..sessions)
                .map(|index| WorkspaceRecoverySession {
                    source_path: format!(".wisp/history/{index}.json"),
                    title: format!("Question {index}"),
                    message_count: 2,
                    created_at: 1_700_000_000,
                    updated_at: 1_700_000_000,
                })
                .collect(),
            skipped: vec![WorkspaceRecoverySkip {
                source_path: ".wisp/history/bad.json".into(),
                reason: Reason::Damaged,
                detail: None,
            }],
        }
    }

    fn done() -> WorkspaceSessionRecoveryResult {
        WorkspaceSessionRecoveryResult {
            project_id: "p".into(),
            project_name: "Study".into(),
            recovered_session_count: 2,
            message_count: 4,
            invalid_archive_count: 1,
            duplicate_archive_count: 0,
        }
    }

    #[test]
    fn a_folder_is_read_previewed_recovered_and_shown() {
        let mut recovery = Recovery::default();
        assert_eq!(recovery.stage, Stage::Choosing);
        assert!(!recovery.busy());
        let ticket = recovery.read(PathBuf::from("/w/study"));
        assert_eq!(recovery.stage, Stage::Reading);
        assert!(recovery.busy() && !recovery.holds());
        assert_eq!(
            recovery.read_finished(ticket, Ok(scan(2))).as_deref(),
            Some("Study")
        );
        assert!(matches!(recovery.stage, Stage::Preview(_)));
        // A name is needed.
        assert!(!recovery.can_recover("  "));
        assert!(recovery.start(" ").is_none());
        assert!(recovery.can_recover("Study"));
        let (folder, ticket) = recovery.start("Study").unwrap();
        assert_eq!(folder, PathBuf::from("/w/study"));
        assert!(recovery.holds() && recovery.busy());
        // Pressing again while it runs starts nothing.
        assert!(recovery.start("Study").is_none());
        assert!(recovery.recovery_finished(ticket, Ok(done())));
        assert_eq!(recovery.recovered().unwrap().project_id, "p");
        assert_eq!(recovery.scan().unwrap().sessions.len(), 2);
        assert!(!recovery.busy() && !recovery.holds());
    }

    #[test]
    fn nothing_recoverable_shows_the_preview_without_recover() {
        let mut recovery = Recovery::default();
        let ticket = recovery.read(PathBuf::from("/w/empty"));
        recovery.read_finished(ticket, Ok(scan(0)));
        assert!(matches!(recovery.stage, Stage::Preview(_)));
        assert!(!recovery.can_recover("Study"));
        assert!(recovery.start("Study").is_none());
        // What is left behind is still listed, with why.
        assert_eq!(recovery.scan().unwrap().skipped.len(), 1);
    }

    #[test]
    fn a_refused_read_asks_for_another_folder_saying_why() {
        let mut recovery = Recovery::default();
        let ticket = recovery.read(PathBuf::from("/w/registered"));
        assert_eq!(
            recovery.read_finished(
                ticket,
                Err("This folder is already registered as a project.".into())
            ),
            None
        );
        assert_eq!(recovery.stage, Stage::Choosing);
        assert!(recovery.error.is_some());
        // Choosing another folder clears it.
        recovery.read(PathBuf::from("/w/other"));
        assert!(recovery.error.is_none());
    }

    #[test]
    fn a_failed_recovery_returns_to_the_preview_with_its_reason() {
        let mut recovery = Recovery::default();
        let ticket = recovery.read(PathBuf::from("/w/study"));
        recovery.read_finished(ticket, Ok(scan(1)));
        let (_, ticket) = recovery.start("Study").unwrap();
        assert!(recovery.recovery_finished(ticket, Err("could not save".into())));
        assert!(matches!(recovery.stage, Stage::Preview(_)));
        assert_eq!(recovery.error.as_deref(), Some("could not save"));
        // It can be tried again.
        assert!(recovery.start("Study").is_some());
    }

    #[test]
    fn late_replies_from_an_earlier_folder_or_opening_are_dropped() {
        let mut recovery = Recovery::default();
        let first = recovery.read(PathBuf::from("/w/one"));
        let second = recovery.read(PathBuf::from("/w/two"));
        assert_eq!(recovery.read_finished(first, Ok(scan(1))), None);
        assert_eq!(recovery.stage, Stage::Reading);
        recovery.read_finished(second, Ok(scan(1)));
        let (_, ticket) = recovery.start("Two").unwrap();
        // Closed while it ran (it is not walked away from in the window,
        // but a window closing drops it): the reply is not this dialog's.
        recovery.close();
        assert_eq!(recovery.stage, Stage::Choosing);
        assert!(!recovery.recovery_finished(ticket, Ok(done())));
        assert_eq!(recovery.stage, Stage::Choosing);
        // A read started before the close is dropped too.
        let mut reopened = Recovery::default();
        let before = reopened.read(PathBuf::from("/w/one"));
        reopened.close();
        assert_eq!(reopened.read_finished(before, Ok(scan(1))), None);
        assert_eq!(reopened.stage, Stage::Choosing);
    }

    #[test]
    fn left_behind_lines_name_the_file_and_why() {
        let line = |reason, detail: Option<&str>| {
            skip_line(&WorkspaceRecoverySkip {
                source_path: ".wisp/history/a.json".into(),
                reason,
                detail: detail.map(str::to_owned),
            })
        };
        assert_eq!(
            line(Reason::Duplicate, Some(".wisp/history/b.json")),
            "a.json · An earlier copy of b.json, which comes instead"
        );
        assert_eq!(
            line(Reason::AlreadyPresent, Some("Kept study")),
            "a.json · Already in the project Kept study"
        );
        assert_eq!(
            line(Reason::Damaged, None),
            "a.json · Damaged: not an archive of messages"
        );
        assert!(!line(Reason::AlreadyPresent, None).contains("{}"));
        assert!(!line(Reason::Duplicate, None).contains("{}"));
    }

    #[test]
    fn counts_and_days_read_as_one_line() {
        let text = summary(&scan(2));
        assert!(text.starts_with("2 conversations, 4 messages · "), "{text}");
        assert!(!text.contains('–'), "one day is said once: {text}");
        assert_eq!(summary(&scan(0)), "0 conversations, 0 messages");
        assert_eq!(
            outcome(&done()),
            "Recovered 2 conversations, 4 messages, into the project Study."
        );
        assert_eq!(date(0), None);
        assert_eq!(date(1_700_000_000).unwrap().len(), 10);
    }

    #[test]
    fn every_word_of_the_dialog_has_chinese() {
        use crate::i18n::{Locale, in_locale};
        for text in [
            "Recover conversations",
            "Recover conversations from a workspace",
            "Recover conversations from a workspace folder's saved history",
            "Brings back the conversations a workspace folder keeps in .wisp/history, as a new project on that folder. Only their messages come back: runs, reviews and other records kept only in a project's database do not. The archives are only read, never changed.",
            "Choose the workspace folder to look in.",
            "Choose folder…",
            "Choose a workspace folder",
            "Looking…",
            "Project name",
            "Will come back",
            "Left behind",
            "No conversation in this folder can be recovered.",
            "Recover {}",
            "Recovering…",
            "Open project",
            "Close",
            "{} conversations, {} messages",
            "Recovered {} conversations, {} messages, into the project {}.",
            "Not a readable file (a link, a folder, empty or over 50 MiB)",
            "Damaged: not an archive of messages",
            "Written by a newer Wisp, in a form this one does not read",
            "Has no message from you",
            "An earlier copy of {}, which comes instead",
            "Already in the project {}",
            "An earlier copy of another archive",
            "Already in a project here",
            // The host's refusals.
            "Cannot open the chosen folder. Check that it still exists and is a folder.",
            "This folder has no .wisp/history folder of saved conversations.",
            "This folder's .wisp/history is a link or a file, not a folder, so it is not read.",
            "This folder has more than 1,000 conversation archives, more than recovery reads.",
            "This folder's conversation archives are larger than the 200 MiB recovery reads.",
            "This folder's conversations hold more than 100,000 messages, more than recovery reads.",
            "This folder is already registered as a project.",
            "This folder keeps its own project database. Open it with Import instead, which brings all of it.",
            "Keep project files separate from the host data directory",
            "This folder cannot be written to, so it cannot become a project.",
            "Give the project a name",
            "The recovered conversations could not be saved. Nothing was added, and the archives were not changed.",
        ] {
            assert_ne!(in_locale(Locale::Zh, text), text, "{text}");
        }
    }
}
