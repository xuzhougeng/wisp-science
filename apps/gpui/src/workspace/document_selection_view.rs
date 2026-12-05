//! Connect rendered selections to existing native file actions without reading
//! their source again. Every callback checks both conversation and preview identity.
use super::{Workspace, notebook_reader};
use crate::{
    document_selection::{self, Owner, Preview},
    i18n::tr,
    layers::Layer,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};

#[derive(Clone, Copy)]
enum Action {
    Copy,
    Chat,
    Aside,
    Quick,
}

impl Workspace {
    pub(super) fn bind_local_text_selection(&self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self
            .preview_text_selectable()
            .then(|| self.files.preview_ticket())
            .flatten()
            .map(|ticket| self.document_owner(Preview::Project(ticket)));
        if self.file_text_selection.borrow_mut().bind(owner) {
            self.file_view.update(cx, |input, cx| {
                let text = input.value();
                input.set_value(text, window, cx);
            });
        }
    }

    pub(super) fn local_text_selected(
        &mut self,
        input: Entity<gpui_component::input::InputState>,
        cx: &mut Context<Self>,
    ) {
        let input = input.read(cx);
        let range = input.selected_byte_range();
        let owner = {
            let mut selection = self.file_text_selection.borrow_mut();
            if !selection.changed(range.clone()) {
                return;
            }
            selection.owner().cloned()
        };
        let Some(owner) = owner
            .filter(|owner| self.preview_text_selectable() && self.document_owner_current(owner))
        else {
            return;
        };
        let text = input.text().slice(range).to_string();
        self.layers.close(Layer::LocalSelectionActions);
        document_selection::receive(&mut self.document_passage, owner, &text);
        cx.notify();
    }

    pub(super) fn bind_remote_text_selection(
        &self,
        owner: Option<Owner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.remote_text_selection.borrow_mut().bind(owner);
        if changed {
            // set_value resets the selection and scroll without taking focus.
            self.remote_text.update(cx, |input, cx| {
                let text = input.value();
                input.set_value(text, window, cx);
            });
        }
    }

    pub(super) fn remote_text_selected(
        &mut self,
        input: Entity<gpui_component::input::InputState>,
        cx: &mut Context<Self>,
    ) {
        let input = input.read(cx);
        let range = input.selected_byte_range();
        let owner = {
            let mut selection = self.remote_text_selection.borrow_mut();
            if !selection.changed(range.clone()) {
                return;
            }
            selection.owner().cloned()
        };
        let Some(owner) = owner.filter(|owner| self.document_owner_current(owner)) else {
            return;
        };
        // InputState returns UTF-8 byte offsets for this rope; copy only the
        // selected bytes, including Unicode, with no second SSH read.
        let text = input.text().slice(range).to_string();
        self.layers.close(Layer::LocalSelectionActions);
        self.layers.close(Layer::RemoteSelectionActions);
        document_selection::receive(&mut self.document_passage, owner, &text);
        cx.notify();
    }

    pub(super) fn document_owner(&self, preview: Preview) -> Owner {
        Owner {
            conversation: self.state.selection(),
            preview,
            as_text: self.file_as_text,
        }
    }

    fn document_owner_current(&self, owner: &Owner) -> bool {
        let local = self.files.preview_ticket();
        let remote = self
            .remote
            .as_ref()
            .and_then(|browse| browse.look.as_ref())
            .filter(|_| self.layers.contains(crate::layers::Layer::RemotePreview));
        owner.current(
            &self.state.selection(),
            local.as_ref(),
            remote,
            self.file_as_text,
        )
    }

    pub(super) fn document_selection_listener(
        &self,
        owner: Owner,
        cx: &Context<Self>,
    ) -> Box<dyn Fn(&str, &mut Window, &mut App)> {
        Box::new(cx.listener(move |this, text: &str, _, cx| {
            if !this.document_owner_current(&owner) {
                return;
            }
            if this
                .document_passage
                .as_ref()
                .is_none_or(|passage| passage.owner != owner || passage.text != text)
            {
                this.layers.close(Layer::LocalSelectionActions);
                this.layers.close(Layer::RemoteSelectionActions);
            }
            document_selection::receive(&mut this.document_passage, owner.clone(), text);
            cx.notify();
        }))
    }

    pub(super) fn bind_document_reader(
        &self,
        reader: Entity<notebook_reader::Reader>,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<notebook_reader::Reader> {
        let listener = self.document_selection_listener(owner.clone(), cx);
        reader.update(cx, |reader, _| reader.on_selection(owner, listener));
        reader
    }

    pub(super) fn bind_workbook_reader(
        &self,
        reader: Entity<super::workbook_view::Reader>,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<super::workbook_view::Reader> {
        let listener = self.document_selection_listener(owner.clone(), cx);
        reader.update(cx, |reader, _| reader.on_selection(owner, listener));
        reader
    }

    pub(super) fn bind_pdf_reader(
        &self,
        reader: Entity<super::pdf_reader::Reader>,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<super::pdf_reader::Reader> {
        let listener = self.document_selection_listener(owner.clone(), cx);
        reader.update(cx, |reader, _| reader.on_selection(owner, listener));
        reader
    }

    pub(super) fn bind_sequence_reader(
        &self,
        reader: Entity<super::sequence_reader::Reader>,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<super::sequence_reader::Reader> {
        let listener = self.document_selection_listener(owner.clone(), cx);
        reader.update(cx, |reader, _| reader.on_selection(owner, listener));
        reader
    }

    pub(super) fn selected_rendered_file(&self) -> Option<(String, String)> {
        let selected = self.document_passage.as_ref()?;
        (matches!(selected.owner.preview, Preview::Project(_))
            && self.document_owner_current(&selected.owner))
        .then(|| (selected.owner.source(), selected.text.clone()))
    }

    /// The fallback Markdown view creates its callback in the same render as its text.
    pub(super) fn local_document_listener(
        &self,
        cx: &Context<Self>,
    ) -> Box<dyn Fn(&str, &mut Window, &mut App)> {
        match self.files.preview_ticket() {
            Some(ticket) => {
                self.document_selection_listener(self.document_owner(Preview::Project(ticket)), cx)
            }
            None => Box::new(|_, _, _| {}),
        }
    }

    fn use_document_selection(
        &mut self,
        owner: Owner,
        text: String,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.document_owner_current(&owner) || self.state.session.is_none() {
            return;
        }
        self.layers.close(Layer::LocalSelectionActions);
        self.layers.close(Layer::RemoteSelectionActions);
        let source = owner.source();
        match action {
            Action::Copy => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Action::Chat if self.read_only().is_none() => {
                let draft = crate::compose::with_file_passage(
                    &self.composer.read(cx).value(),
                    &source,
                    &text,
                );
                self.state.save_draft(draft.clone());
                self.keep_conversation_beside(window, cx);
                self.fill_composer(draft, window, cx);
            }
            Action::Aside => {
                if let Some(quote) = crate::aside::Quote::of_selection(&source, &text) {
                    self.aside_quotes.push(quote);
                    self.open_aside(window, cx);
                }
            }
            Action::Quick if self.read_only().is_none() => self.open_passage_quick_actions(
                wisp_dto::QuickActionSelection {
                    selection: text,
                    source_path: Some(source),
                },
                window,
                cx,
            ),
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn open_document_selection_actions(&mut self, remote: bool, cx: &mut Context<Self>) {
        if self.state.session.is_some()
            && !self.selection_popup.enabled
            && self.document_passage.as_ref().is_some_and(|passage| {
                matches!(passage.owner.preview, Preview::Ssh { .. }) == remote
                    && self.document_owner_current(&passage.owner)
            })
        {
            self.layers.open(if remote {
                Layer::RemoteSelectionActions
            } else {
                Layer::LocalSelectionActions
            });
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn document_actions(&self, remote: bool, cx: &mut Context<Self>) -> Option<Div> {
        let manual = if remote {
            Layer::RemoteSelectionActions
        } else {
            Layer::LocalSelectionActions
        };
        if !self.selection_popup.visible(self.layers.contains(manual)) {
            return None;
        }
        let selected = self.document_passage.as_ref()?;
        if matches!(selected.owner.preview, Preview::Ssh { .. }) != remote
            || !self.document_owner_current(&selected.owner)
            || self.state.session.is_none()
        {
            return None;
        }
        let mut bar = div().h_flex().flex_wrap().gap_1().px_3().py_1();
        for (id, label, action) in [
            ("selection-copy", tr("Copy selected text"), Action::Copy),
            ("remote-selection-chat", tr("Add to chat"), Action::Chat),
            (
                "remote-selection-aside",
                tr("Ask aside about the selected text"),
                Action::Aside,
            ),
            ("remote-selection-quick", tr("Quick actions"), Action::Quick),
        ] {
            let owner = selected.owner.clone();
            let text = selected.text.clone();
            let disabled = !matches!(action, Action::Aside | Action::Copy)
                && (self.read_only().is_some()
                    || matches!(action, Action::Quick) && self.quick_submissions.busy());
            bar = bar.child(
                Button::new(SharedString::from(format!("{id}-{remote}")))
                    .label(label)
                    .small()
                    .ghost()
                    .disabled(disabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.use_document_selection(owner.clone(), text.clone(), action, window, cx)
                    })),
            );
        }
        Some(bar)
    }
}
