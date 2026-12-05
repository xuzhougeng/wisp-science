//! A rendered passage belongs to one conversation, preview opening and view mode.
use crate::{
    files::{RemoteLook, Ticket},
    state::Selection,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
    Project(Ticket),
    Ssh {
        request: uuid::Uuid,
        alias: String,
        path: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub conversation: Selection,
    pub preview: Preview,
    pub as_text: bool,
}

impl Owner {
    pub fn current(
        &self,
        conversation: &Selection,
        local: Option<&Ticket>,
        remote: Option<&RemoteLook>,
        as_text: bool,
    ) -> bool {
        &self.conversation == conversation
            && self.as_text == as_text
            && match &self.preview {
                Preview::Project(ticket) => local == Some(ticket),
                Preview::Ssh {
                    request,
                    alias,
                    path,
                } => remote.is_some_and(|look| {
                    look.request == *request && look.alias == *alias && look.path == *path
                }),
            }
    }

    pub fn source(&self) -> String {
        match &self.preview {
            Preview::Project(ticket) => ticket.path.clone(),
            Preview::Ssh { alias, path, .. } => format!("ssh:{alias}:{path}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    pub owner: Owner,
    pub text: String,
}

/// A deselection in a different preview must not erase the active passage.
pub fn receive(kept: &mut Option<Passage>, owner: Owner, text: &str) {
    if text.trim().is_empty() {
        if kept.as_ref().is_some_and(|old| old.owner == owner) {
            *kept = None;
        }
    } else {
        *kept = Some(Passage {
            owner,
            text: text.to_owned(),
        });
    }
}

/// One reused read-only input must forget its selection when its owner or
/// representation changes. The view resets the input only when bind returns true.
#[derive(Default)]
pub struct RawSelection {
    owner: Option<Owner>,
    range: std::ops::Range<usize>,
}
impl RawSelection {
    pub fn bind(&mut self, owner: Option<Owner>) -> bool {
        if self.owner == owner {
            return false;
        }
        self.owner = owner;
        self.range = 0..0;
        true
    }
    pub fn owner(&self) -> Option<&Owner> {
        self.owner.as_ref()
    }
    pub fn changed(&mut self, range: std::ops::Range<usize>) -> bool {
        if self.owner.is_none() || self.range == range {
            return false;
        }
        self.range = range;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub index: usize,
    pub plain: bool,
}

/// Rich readers have many independent text nodes. Empty events only clear the
/// node they came from; switching a representation invalidates its old callbacks.
#[derive(Default)]
pub struct Parts {
    owner: Option<Owner>,
    epoch: u64,
    selected: Option<(Part, String)>,
}

impl Parts {
    pub fn bind(&mut self, owner: Owner) {
        if self.owner.as_ref() != Some(&owner) {
            self.epoch = self.epoch.wrapping_add(1);
            self.selected = None;
            self.owner = Some(owner);
        }
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn text(&self) -> &str {
        self.selected.as_ref().map_or("", |(_, text)| text)
    }
    pub fn select(&mut self, epoch: u64, part: Part, text: &str) -> bool {
        if epoch != self.epoch {
            return false;
        }
        if text.trim().is_empty() {
            if self.selected.as_ref().is_some_and(|(old, _)| *old == part) {
                self.selected = None;
                return true;
            }
            return false;
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|(old, old_text)| *old == part && old_text == text)
        {
            return false;
        }
        self.selected = Some((part, text.to_owned()));
        true
    }
    pub fn switch(&mut self, index: usize) -> bool {
        self.epoch = self.epoch.wrapping_add(1);
        if self
            .selected
            .as_ref()
            .is_some_and(|(part, _)| part.index == index)
        {
            self.selected = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files::FilesState, state::WorkspaceState};
    fn conversation() -> Selection {
        Selection {
            generation: 1,
            project: Some("p".into()),
            session: Some("s".into()),
        }
    }
    fn local(files: &FilesState) -> Owner {
        Owner {
            conversation: conversation(),
            preview: Preview::Project(files.preview_ticket().unwrap()),
            as_text: false,
        }
    }

    #[test]
    fn local_raw_selection_resets_when_a_preview_or_source_mode_is_replaced() {
        let mut files = FilesState::default();
        files.set_project(Some("p"));
        files.begin_preview("notes.txt");
        let mut owner = local(&files);
        let mut selected = RawSelection::default();
        assert!(selected.bind(Some(owner.clone())));
        assert!(selected.changed(0..6)); // UTF-8 byte offsets: two Chinese characters.
        assert!(!selected.changed(0..6));
        assert!(!selected.bind(Some(owner.clone())));
        files.begin_preview("notes.txt"); // reopening the same path is a new owner.
        owner = local(&files);
        assert!(selected.bind(Some(owner.clone())));
        assert!(!selected.changed(0..0));
        assert!(selected.changed(0..6));
        owner.as_text = true;
        assert!(selected.bind(Some(owner.clone())));
        assert!(!selected.changed(0..0));
        assert!(selected.changed(0..6));
        owner.conversation.generation += 1;
        assert!(selected.bind(Some(owner.clone())));
        assert!(!selected.changed(0..0));
        assert!(selected.bind(None)); // rendered viewer owns selection instead.
        assert!(!selected.changed(0..6));
        assert!(selected.bind(Some(owner)));
        assert!(selected.changed(0..6));
    }

    #[test]
    fn remote_raw_selection_resets_on_conversation_preview_and_mode_changes() {
        let look = RemoteLook::new("lab".into(), "/notes.txt".into(), None);
        let mut owner = Owner {
            conversation: conversation(),
            as_text: false,
            preview: Preview::Ssh {
                request: look.request,
                alias: look.alias.clone(),
                path: look.path.clone(),
            },
        };
        let mut selected = RawSelection::default();
        assert!(!selected.changed(0..3));
        assert!(selected.bind(Some(owner.clone())));
        assert!(selected.changed(0..3));
        assert!(!selected.changed(0..3));
        assert!(!selected.bind(Some(owner.clone())));
        assert!(selected.changed(3..3)); // deselection clears the action bar
        owner.conversation.generation += 2; // A -> B -> A also invalidates
        assert!(selected.bind(Some(owner.clone())));
        assert_eq!(selected.owner(), Some(&owner));
        assert!(selected.changed(0..3));
        owner.as_text = true;
        assert!(selected.bind(Some(owner.clone())));
        assert!(selected.changed(0..3));
        assert!(selected.bind(None)); // rendered view cannot use hidden source selection
        assert!(!selected.changed(0..3));
        assert!(selected.owner().is_none());
        if let Preview::Ssh { request, .. } = &mut owner.preview {
            *request = uuid::Uuid::new_v4();
        }
        assert!(selected.bind(Some(owner.clone())));
        assert!(selected.changed(0..3));
        assert!(owner.source().starts_with("ssh:lab:"));
    }

    #[test]
    fn rendered_selection_follows_the_exact_file_opening_not_listing_refreshes() {
        let mut files = FilesState::default();
        files.set_project(Some("p"));
        files.begin_preview("notes.md").unwrap();
        let owner = local(&files);
        files.begin("data");
        assert!(owner.current(
            &conversation(),
            files.preview_ticket().as_ref(),
            None,
            false
        ));
        files.close_preview();
        assert!(!owner.current(
            &conversation(),
            files.preview_ticket().as_ref(),
            None,
            false
        ));
        files.begin_preview("notes.md");
        assert!(!owner.current(
            &conversation(),
            files.preview_ticket().as_ref(),
            None,
            false
        ));
        let latest = local(&files);
        assert!(!latest.current(&conversation(), files.preview_ticket().as_ref(), None, true));
        files.set_project(Some("other"));
        files.begin_preview("notes.md");
        assert!(!latest.current(
            &conversation(),
            files.preview_ticket().as_ref(),
            None,
            false
        ));
    }

    #[test]
    fn rendered_selection_rejects_other_remote_hosts_reopens_and_conversation_returns() {
        let look = RemoteLook::new("lab".into(), "/notes.md".into(), None);
        let mut state = WorkspaceState::default();
        state.select(Some("p".into()), Some("s".into()));
        let owner = Owner {
            conversation: state.selection(),
            preview: Preview::Ssh {
                request: look.request,
                alias: look.alias.clone(),
                path: look.path.clone(),
            },
            as_text: false,
        };
        assert!(owner.current(&state.selection(), None, Some(&look), false));
        assert_eq!(owner.source(), "ssh:lab:/notes.md");
        let mut other = look.clone();
        other.alias = "other".into();
        assert!(!owner.current(&state.selection(), None, Some(&other), false));
        other = RemoteLook::new("lab".into(), "/notes.md".into(), None);
        assert!(!owner.current(&state.selection(), None, Some(&other), false));
        assert!(!owner.current(&state.selection(), None, None, false));
        state.select(Some("p".into()), Some("b".into()));
        state.select(Some("p".into()), Some("s".into()));
        assert!(!owner.current(&state.selection(), None, Some(&look), false));
    }

    #[test]
    fn rendered_selection_clears_only_its_own_document_and_keeps_unicode_verbatim() {
        let mut files = FilesState::default();
        files.set_project(Some("p"));
        files.begin_preview("notes.md");
        let first = local(&files);
        files.begin_preview("other.md");
        let second = local(&files);
        let mut kept = None;
        receive(&mut kept, first.clone(), "  中文\nsecond line  ");
        receive(&mut kept, second, "");
        assert_eq!(kept.as_ref().unwrap().text, "  中文\nsecond line  ");
        receive(&mut kept, first, " \n ");
        assert!(kept.is_none());
    }

    #[test]
    fn rendered_selection_reader_rebinds_after_mode_and_conversation_switches() {
        let mut files = FilesState::default();
        files.set_project(Some("p"));
        files.begin_preview("notes.html");
        let mut owner = local(&files);
        let mut parts = Parts::default();
        parts.bind(owner.clone());
        let epoch = parts.epoch();
        let part = Part {
            index: 0,
            plain: false,
        };
        assert!(parts.select(epoch, part, "quoted"));
        parts.bind(owner.clone());
        assert_eq!(parts.text(), "quoted");
        assert_eq!(parts.epoch(), epoch);
        owner.as_text = true;
        parts.bind(owner.clone());
        assert_eq!(parts.text(), "");
        owner.as_text = false;
        parts.bind(owner.clone());
        assert!(!parts.select(epoch, part, "hidden old selection"));
        assert!(parts.select(parts.epoch(), part, "new quote"));
        let previous = parts.epoch();
        owner.conversation.generation += 1;
        parts.bind(owner);
        assert_eq!(parts.text(), "");
        assert!(!parts.select(previous, part, "old conversation"));
        assert!(parts.select(parts.epoch(), part, "new conversation"));
    }

    #[test]
    fn rendered_selection_parts_ignore_old_empty_events_and_switched_representations() {
        let mut parts = Parts::default();
        let a = Part {
            index: 0,
            plain: false,
        };
        let b = Part {
            index: 1,
            plain: false,
        };
        assert!(parts.select(0, a, "first"));
        assert!(parts.select(0, b, "中文"));
        assert!(!parts.select(0, a, ""));
        assert_eq!(parts.text(), "中文");
        assert!(parts.switch(1));
        assert_eq!(parts.text(), "");
        assert!(!parts.select(0, b, "stale html"));
        assert!(parts.select(
            parts.epoch(),
            Part {
                index: 1,
                plain: true
            },
            "plain text"
        ));
        assert!(!parts.switch(0));
        assert_eq!(parts.text(), "plain text");
        assert!(!parts.select(1, b, "old html after another toggle"));
    }
}
