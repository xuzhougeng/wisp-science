//! Frozen inputs and reply ownership for native contextual quick actions.
use crate::{
    compose::{self, Chip},
    state::Selection,
};
use wisp_dto::QuickActionSelection;

/// Reads cannot roll back a newer write; only one library mutation is pending.
#[derive(Default)]
pub struct LibraryRequests {
    revision: u64,
    writing: bool,
}
impl LibraryRequests {
    pub fn busy(&self) -> bool {
        self.writing
    }
    pub fn read(&mut self) -> Option<u64> {
        if self.writing {
            return None;
        }
        self.revision = self.revision.wrapping_add(1);
        Some(self.revision)
    }
    pub fn write(&mut self) -> Option<u64> {
        let revision = self.read()?;
        self.writing = true;
        Some(revision)
    }
    pub fn accepts_read(&self, revision: u64) -> bool {
        !self.writing && self.revision == revision
    }
    pub fn finish(&mut self, revision: u64) -> bool {
        if !self.writing || self.revision != revision {
            return false;
        }
        self.writing = false;
        true
    }
}

pub fn active_action<'a>(
    actions: &'a [wisp_dto::native_quick_actions::QuickAction],
    id: &str,
    workflow: bool,
) -> Option<&'a wisp_dto::native_quick_actions::QuickAction> {
    actions
        .iter()
        .find(|action| action.id == id && action.enabled && action.starts_workflow() == workflow)
}

pub fn icon_name(action: &wisp_dto::native_quick_actions::QuickAction) -> &'static str {
    if let Some(name) = crate::assets::known_icon(&action.icon) {
        name
    } else if action.workflow.is_empty() {
        "file-play"
    } else {
        "swarm"
    }
}

/// The compiled selection action has no backend request: prepare a quote and skill
/// in the same conversation, preserving existing text and deduplicating repeats.
pub fn literature_draft(source: &Source, current: &str, prompt: &str) -> Option<String> {
    if !matches!(source, Source::Passage(_)) {
        return None;
    }
    let prepared = source.draft("", prompt);
    if current.contains(&prepared) {
        return Some(current.to_owned());
    }
    Some(if current.trim_end().is_empty() {
        prepared
    } else {
        format!("{}\n\n{prepared}", current.trim_end())
    })
}

pub fn label(action: &wisp_dto::native_quick_actions::QuickAction) -> String {
    if action.is_builtin() && action.name == "Research literature" {
        crate::i18n::tr("Research literature").into()
    } else {
        action.name.clone()
    }
}

pub fn description(action: &wisp_dto::native_quick_actions::QuickAction) -> String {
    if action.is_builtin() {
        crate::i18n::tr("Prepare the selected passage for a literature-review turn in the current conversation.").into()
    } else {
        action.description.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    owner: Selection,
    pub input: QuickActionSelection,
}

impl Passage {
    pub fn new(owner: Selection, input: QuickActionSelection) -> Result<Self, String> {
        Ok(Self {
            owner,
            input: wisp_app::quick_actions::checked(&input).map_err(|e| e.to_string())?,
        })
    }

    pub fn source(&self, owner: &Selection) -> Option<Source> {
        (&self.owner == owner).then(|| Source::Passage(self.input.clone()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Composer(String),
    Passage(QuickActionSelection),
}

impl Source {
    pub fn draft(&self, current: &str, prompt: &str) -> String {
        let Self::Passage(input) = self else {
            return compose::with_quick_action(current, prompt);
        };
        let quoted = match &input.source_path {
            Some(path) => compose::with_file_passage(current, path, &input.selection),
            None => {
                // This passage already passed the 6000-character limit. Generic
                // message quoting shortens at 1500 and must not drop its tail.
                let quote = wisp_dto::blockquote_lines(&input.selection);
                if current.trim_end().is_empty() {
                    quote
                } else {
                    format!("{}\n\n{quote}", current.trim_end())
                }
            }
        };
        // Even a passage ending with the action's words is still evidence;
        // it cannot substitute for the actual request after the quote.
        format!("{}\n\n{prompt}", quoted.trim_end())
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    ticket: u64,
    owner: Selection,
    draft: String,
    attachments: Vec<Chip>,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    Open {
        clear_draft: bool,
    },
    /// Work was prepared, but the user has continued editing or opened another surface.
    KeepDraft,
    /// A different conversation, including A -> B -> A. Refresh lists only.
    Detached,
}

#[derive(Default)]
pub struct Submissions {
    next: u64,
    pending: Option<u64>,
}

impl Submissions {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn begin(
        &mut self,
        owner: Selection,
        draft: String,
        attachments: Vec<Chip>,
        source: Source,
    ) -> Option<Request> {
        if self.busy() || owner.project.is_none() {
            return None;
        }
        self.next += 1;
        self.pending = Some(self.next);
        Some(Request {
            ticket: self.next,
            owner,
            draft,
            attachments,
            source,
        })
    }

    pub fn finish(
        &mut self,
        request: &Request,
        owner: &Selection,
        draft: &str,
        attachments: &[Chip],
        can_open: bool,
    ) -> Option<Completion> {
        if self.pending != Some(request.ticket) {
            return None;
        }
        self.pending = None;
        Some(if &request.owner != owner {
            Completion::Detached
        } else if !can_open || request.draft != draft || request.attachments != attachments {
            Completion::KeepDraft
        } else {
            Completion::Open {
                clear_draft: matches!(request.source, Source::Composer(_)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WorkspaceState;

    fn owner() -> Selection {
        Selection {
            generation: 1,
            project: Some("p".into()),
            session: Some("s".into()),
        }
    }
    fn passage() -> QuickActionSelection {
        QuickActionSelection {
            selection: "第一行\nSecond line".into(),
            source_path: None,
        }
    }

    #[test]
    fn builtin_literature_prepares_full_quote_and_skill_without_replacing_draft() {
        use wisp_dto::native_quick_actions::{LITERATURE_PROMPT, LITERATURE_SKILL};
        for source_path in [
            None,
            Some("notes/研究.md".into()),
            Some("ssh:lab:/notes.md".into()),
        ] {
            let input = QuickActionSelection {
                selection: "文".repeat(6000),
                source_path,
            };
            let source = Source::Passage(input);
            let draft = literature_draft(&source, "Unsent question", LITERATURE_PROMPT).unwrap();
            assert!(draft.starts_with("Unsent question\n\n"));
            assert!(draft.contains(&"文".repeat(6000)));
            assert!(draft.ends_with(LITERATURE_PROMPT));
            assert_eq!(
                literature_draft(&source, &draft, LITERATURE_PROMPT),
                Some(draft)
            );
        }
        assert!(
            literature_draft(
                &Source::Composer("typed".into()),
                "typed",
                LITERATURE_PROMPT
            )
            .is_none()
        );
        let mut chips = compose::Pending::default();
        chips.add(Chip::File("data.csv".into()));
        chips.add(Chip::Skill(LITERATURE_SKILL.into()));
        chips.add(Chip::Skill(LITERATURE_SKILL.into()));
        assert_eq!(
            chips.chips(),
            &[
                Chip::File("data.csv".into()),
                Chip::Skill(LITERATURE_SKILL.into())
            ]
        );
    }

    #[test]
    fn builtin_literature_is_selection_only_and_cannot_route_to_workflow() {
        use wisp_dto::native_quick_actions::{LITERATURE_ACTION_ID, QuickAction};
        let mut actions = vec![QuickAction {
            id: LITERATURE_ACTION_ID.into(),
            name: "My review".into(),
            workflow: "literature_evidence_review".into(),
            ..Default::default()
        }];
        assert!(actions[0].offered(true));
        assert!(!actions[0].offered(false));
        assert!(active_action(&actions, LITERATURE_ACTION_ID, false).is_some());
        assert!(active_action(&actions, LITERATURE_ACTION_ID, true).is_none());
        assert_eq!(label(&actions[0]), "My review");
        actions[0].enabled = false;
        assert!(!actions[0].offered(true));
        assert!(active_action(&actions, LITERATURE_ACTION_ID, false).is_none());
        actions[0].id = "custom".into();
        actions[0].enabled = true;
        assert!(actions[0].starts_workflow());
        assert!(actions[0].offered(false));
    }

    #[test]
    fn quick_metadata_library_reads_cannot_rollback_writes_or_overlap_them() {
        let mut requests = LibraryRequests::default();
        let old = requests.read().unwrap();
        let current = requests.read().unwrap();
        assert!(!requests.accepts_read(old));
        assert!(requests.accepts_read(current));
        let write = requests.write().unwrap();
        assert!(!requests.accepts_read(current));
        assert!(requests.read().is_none());
        assert!(requests.write().is_none());
        assert!(!requests.finish(current));
        assert!(requests.busy());
        assert!(requests.finish(write));
        assert!(!requests.finish(write));
        assert!(!requests.accepts_read(current));
        assert!(requests.read().is_some());
    }

    #[test]
    fn quick_metadata_stale_menu_rechecks_enable_binding_and_icon_fallback() {
        use wisp_dto::native_quick_actions::QuickAction;
        let mut actions = vec![QuickAction {
            id: "a".into(),
            prompt: "request".into(),
            icon: "search".into(),
            ..Default::default()
        }];
        assert!(active_action(&actions, "a", false).is_some());
        assert_eq!(icon_name(&actions[0]), "search");
        actions[0].enabled = false;
        assert!(active_action(&actions, "a", false).is_none());
        actions[0].enabled = true;
        actions[0].workflow = "saved".into();
        assert!(active_action(&actions, "a", false).is_none());
        assert!(active_action(&actions, "a", true).is_some());
        actions[0].icon = "future-icon".into();
        assert_eq!(icon_name(&actions[0]), "swarm");
        actions[0].workflow.clear();
        assert_eq!(icon_name(&actions[0]), "file-play");
        assert!(active_action(&[], "a", false).is_none());
    }

    #[test]
    fn quick_selection_menu_freezes_text_and_checks_conversation_generation() {
        let mut input = passage();
        let menu = Passage::new(owner(), input.clone()).unwrap();
        input.selection = "Later selection".into();
        assert_eq!(menu.source(&owner()), Some(Source::Passage(passage())));
        let mut changed = owner();
        changed.generation += 2;
        assert!(menu.source(&changed).is_none());
        changed = owner();
        changed.project = Some("another".into());
        assert!(menu.source(&changed).is_none());
        input.selection = " \n ".into();
        assert!(Passage::new(owner(), input).is_err());
    }

    #[test]
    fn quick_selection_prompt_keeps_the_draft_quote_and_source() {
        assert_eq!(
            Source::Passage(passage()).draft("Unsent question", "Review this: "),
            "Unsent question\n\n> 第一行\n> Second line\n\nReview this: "
        );
        let mut file = passage();
        file.source_path = Some("scripts/分析`x.R".into());
        let draft = Source::Passage(file).draft("Unsent question", "Review this");
        assert!(draft.contains("workspace file `scripts/分析\\`x.R`"));
        assert!(draft.contains("> 第一行\n> Second line\n\nUnsent question"));
        assert!(draft.ends_with("Review this"));
        assert_eq!(
            Source::Composer("typed".into()).draft("typed", "Review this: "),
            "typed\n\nReview this: "
        );
    }

    #[test]
    fn quick_selection_prompt_keeps_the_whole_passage_and_always_appends_the_request() {
        let mut input = passage();
        input.selection = format!("{}\nReview this", "文".repeat(5900));
        let draft = Source::Passage(input.clone()).draft("Unsent", "Review this");
        assert!(draft.contains(&"文".repeat(5900)));
        assert!(draft.ends_with("> Review this\n\nReview this"));
        assert!(!draft.contains('…'));
        input.source_path = Some("source.txt".into());
        let draft = Source::Passage(input).draft("", "Review this");
        assert!(draft.ends_with("> Review this\n\nReview this"));
    }

    #[test]
    fn quick_selection_submission_is_single_and_does_not_consume_original_draft() {
        let mut runs = Submissions::default();
        let request = runs
            .begin(owner(), "Unsent".into(), vec![], Source::Passage(passage()))
            .unwrap();
        assert!(runs.busy());
        assert!(
            runs.begin(owner(), "Unsent".into(), vec![], Source::Passage(passage()))
                .is_none()
        );
        assert_eq!(
            runs.finish(&request, &owner(), "Unsent", &[], true),
            Some(Completion::Open { clear_draft: false })
        );
        assert!(!runs.busy());
        let next = runs
            .begin(
                owner(),
                "Typed".into(),
                vec![],
                Source::Composer("Typed".into()),
            )
            .unwrap();
        assert!(
            runs.finish(&request, &owner(), "Unsent", &[], true)
                .is_none()
        );
        assert!(runs.busy());
        assert_eq!(
            runs.finish(&next, &owner(), "Typed", &[], true),
            Some(Completion::Open { clear_draft: true })
        );
    }

    #[test]
    fn quick_selection_reply_preserves_new_text_attachments_and_foreground_surfaces() {
        for (text, chips, can_open) in [
            ("New text", vec![], true),
            (
                "Unsent",
                vec![Chip::Workflow {
                    id: "new".into(),
                    name: "New".into(),
                }],
                true,
            ),
            ("Unsent", vec![], false),
        ] {
            let mut runs = Submissions::default();
            let request = runs
                .begin(owner(), "Unsent".into(), vec![], Source::Passage(passage()))
                .unwrap();
            assert_eq!(
                runs.finish(&request, &owner(), text, &chips, can_open),
                Some(Completion::KeepDraft)
            );
            assert!(!runs.busy());
        }
    }

    #[test]
    fn quick_selection_reply_never_reopens_a_conversation_after_switching_away_and_back() {
        let mut state = WorkspaceState::default();
        state.select(Some("p".into()), Some("s".into()));
        let mut runs = Submissions::default();
        let request = runs
            .begin(
                state.selection(),
                "Unsent".into(),
                vec![],
                Source::Passage(passage()),
            )
            .unwrap();
        state.select(Some("p".into()), Some("other".into()));
        state.select(Some("p".into()), Some("s".into()));
        assert_eq!(
            runs.finish(&request, &state.selection(), "Unsent", &[], true),
            Some(Completion::Detached)
        );
        assert!(!runs.busy());
    }
}
