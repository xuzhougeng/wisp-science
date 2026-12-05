//! The Aside tab of the side panel: questions about the open conversation
//! that are answered beside it and never become part of it. A passage
//! selected in a file's text can be quoted into the next question, as the
//! WebView's "Quote in side chat" does.
use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};

use super::{Workspace, shell::icon_button, surfaces};
use crate::{aside, assets::icon, backend::receive, panel::PanelTab};

impl Workspace {
    /// Opens the tab with the caret in its question field.
    pub(super) fn open_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_panel_tab(PanelTab::Aside, window, cx);
        self.aside_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Opens the tab to ask about one run, its live snapshot going along.
    pub(super) fn open_aside_about_run(
        &mut self,
        run: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.aside_run = Some((run, title));
        self.open_aside(window, cx);
    }

    /// Quotes the passage selected in the previewed file's text into the
    /// next side question and opens the tab, as the WebView's "Quote in
    /// side chat" does with a selection. With nothing selected it says so.
    pub(super) fn quote_selection_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, text)) = self.selected_file_passage(window, cx) else {
            return;
        };
        if let Some(quote) = aside::Quote::of_selection(&path, &text) {
            self.aside_quotes.push(quote);
            self.open_aside(window, cx);
            cx.notify();
        }
    }

    pub(super) fn selected_file_passage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let path = self.files.preview_path.clone()?;
        if self.preview_rendered_selectable() {
            let selected = self.selected_rendered_file();
            self.file_notice = selected
                .is_none()
                .then(|| tr("Select a passage of the text first.").into());
            cx.notify();
            return selected;
        }
        // A menu opened in source mode must not read a hidden input after a
        // switch back to the scientific/table view.
        if !self.preview_text_selectable() {
            return None;
        }
        // UTF-16 offsets, as the input gives them.
        let selected = self.file_view.update(cx, |input, cx| {
            let range = input.selected_text_range(false, window, cx)?.range;
            if range.is_empty() {
                return None;
            }
            input.text_for_range(range, &mut None, window, cx)
        });
        if let Some(text) = selected.filter(|s| !s.trim().is_empty()) {
            self.file_notice = None;
            return Some((path, text));
        }
        self.file_notice = Some(tr("Select a passage of the text first.").into());
        cx.notify();
        None
    }

    pub(super) fn quote_file_into_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only().is_some() || self.state.session.is_none() {
            return;
        }
        let Some((path, text)) = self.selected_file_passage(window, cx) else {
            return;
        };
        let draft =
            crate::compose::with_file_passage(&self.composer.read(cx).value(), &path, &text);
        self.state.save_draft(draft.clone());
        self.keep_conversation_beside(window, cx);
        self.fill_composer(draft, window, cx);
        cx.notify();
    }

    pub(super) fn save_file_highlight(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, session)) = self.state.project.clone().zip(self.state.session.clone())
        else {
            return;
        };
        let Some((path, text)) = self.selected_file_passage(window, cx) else {
            return;
        };
        let reply = self.backend.star_file_passage(project, session, path, text);
        self.change_favorites(reply, |_, _, _, _| {}, window, cx);
    }

    /// Asks what is in the question field about the open conversation,
    /// with the quoted passages before it.
    pub(super) fn ask_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(session)) =
            (self.state.project.clone(), self.state.session.clone())
        else {
            return;
        };
        let typed = self.aside_input.read(cx).value().to_string();
        let question = aside::question_with_quotes(&typed, &self.aside_quotes);
        let thread = self.asides.entry(session.clone()).or_default();
        let Some(earlier) = thread.ask(&question) else {
            return;
        };
        let agent = thread.agent.clone();
        let generation = thread.generation;
        self.aside_quotes.clear();
        self.aside_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let reply = self.backend.ask_aside(
            project,
            session.clone(),
            self.aside_run.as_ref().map(|(run, _)| run.clone()),
            agent,
            earlier,
            question,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                // Filed with its own conversation, whichever is open now.
                if let Some(thread) = this
                    .asides
                    .get_mut(&session)
                    .filter(|thread| thread.generation == generation && thread.asking.is_some())
                {
                    thread.answered_with(answer);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_aside_tab(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let session = self.state.session.clone();
        let thread = session.as_ref().and_then(|id| self.asides.get(id));
        let asking = thread.is_some_and(|thread| thread.asking.is_some());
        let selected = thread.and_then(|thread| thread.agent.as_deref());
        let agents = self.acp_agents.as_deref().unwrap_or_default();
        let mut responders = div().h_flex().flex_wrap().gap_1();
        if let Some(frame) = &session
            && (!agents.is_empty() || selected.is_some())
        {
            let choices = std::iter::once((None, tr("This conversation's model").to_owned()))
                .chain(
                    agents
                        .iter()
                        .map(|row| (Some(row.agent.id.clone()), row.agent.label.clone())),
                );
            for (index, (id, label)) in choices.enumerate() {
                let frame = frame.clone();
                responders = responders.child(
                    surfaces::choice_chip(
                        ("aside-responder", index),
                        selected == id.as_deref(),
                        cx,
                    )
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.asides.entry(frame.clone()).or_default().agent = id.clone();
                        cx.notify();
                    })),
                );
            }
            if selected.is_some_and(|id| !agents.iter().any(|row| row.agent.id == id)) {
                responders = responders.child(surfaces::panel_note(
                    tr("The selected ACP agent is no longer available."),
                    cx,
                ));
            }
        }
        // Before anything is asked the hint is what the tab has to say.
        let hint = aside::hint(session.is_some());
        let mut list = div()
            .id("aside-thread")
            .v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(if thread.is_some_and(|thread| !thread.is_empty()) {
                surfaces::panel_note(hint, cx).pb_1()
            } else {
                surfaces::panel_empty(hint, cx)
            });
        for (index, entry) in thread.iter().flat_map(|thread| &thread.entries).enumerate() {
            let mut block = surfaces::panel_entry(cx).child(div().child(entry.question.clone()));
            block = match &entry.answer {
                Ok(answer) => {
                    let copied = answer.clone();
                    block
                        .child(
                            surfaces::markdown(
                                SharedString::from(format!("aside-answer-{index}")),
                                crate::present::answer_markdown(answer).into_owned(),
                                window,
                                cx,
                            )
                            .selectable(true),
                        )
                        .child(
                            div().h_flex().child(
                                icon_button(
                                    SharedString::from(format!("aside-copy-{index}")),
                                    "copy",
                                    tr("Copy the answer"),
                                )
                                .xsmall()
                                .on_click(cx.listener(
                                    move |_, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copied.clone(),
                                        ));
                                    },
                                )),
                            ),
                        )
                }
                Err(problem) => block.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(problem)),
                ),
            };
            // The passages from earlier it was given, as the answer cites them.
            if !entry.sources.is_empty() {
                let mut sources = div().v_flex().gap_1().child(surfaces::panel_section(
                    crate::i18n::fill(tr("Evidence ({})"), &[&entry.sources.len()]),
                    cx,
                ));
                for (index, source) in entry.sources.iter().enumerate() {
                    sources = sources.child(
                        div()
                            .v_flex()
                            .pl_2()
                            .border_l_2()
                            .border_color(border)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(aside::source_line(index, source)),
                            )
                            .child(div().text_xs().line_clamp(3).child(source.excerpt.clone())),
                    );
                }
                block = block.child(sources);
            }
            list = list.child(block);
        }
        if let Some(question) = thread.and_then(|thread| thread.asking.as_ref()) {
            list = list.child(
                surfaces::panel_entry(cx)
                    .child(div().child(question.clone()))
                    .child(div().text_color(muted).child(tr("Asking…"))),
            );
        }
        let mut actions = div().h_flex().gap_2().justify_end();
        if thread.is_some_and(|thread| !thread.is_empty()) {
            actions = actions.child(
                Button::new("aside-clear")
                    .label(tr("Clear"))
                    .small()
                    .ghost()
                    .tooltip(tr("Forget these questions and answers"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(session) = &this.state.session {
                            if let Some(thread) = this.asides.get_mut(session) {
                                thread.clear();
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        actions = actions.child(
            Button::new("aside-ask")
                .label(tr("Ask"))
                .small()
                .primary()
                .disabled(session.is_none() || asking)
                .on_click(cx.listener(|this, _, window, cx| this.ask_aside(window, cx))),
        );
        // A question about one run says so, and can go back to the
        // conversation as a whole.
        let about = self.aside_run.as_ref().map(|(_, title)| {
            div()
                .h_flex()
                .gap_1()
                .text_xs()
                .text_color(muted)
                .child(div().flex_1().min_w_0().truncate().child(crate::i18n::fill(
                    tr("About the run “{}”: its live state goes along"),
                    &[title],
                )))
                .child(
                    icon_button(
                        "aside-run-clear",
                        "close",
                        tr("Ask about the conversation instead"),
                    )
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.aside_run = None;
                        cx.notify();
                    })),
                )
        });
        // The passages quoted into the next question, each taken back
        // with its ×, as the WebView's side chat shows its quote chips.
        let quotes = (!self.aside_quotes.is_empty()).then(|| {
            let mut chips = div().h_flex().flex_wrap().gap_1();
            for (index, quote) in self.aside_quotes.iter().enumerate() {
                let full = SharedString::from(quote.text.clone());
                chips = chips.child(
                    Self::chip_box(cx)
                        .id(("aside-quote", index))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                        })
                        .child(icon("doc").text_color(muted))
                        .child(div().max_w(px(220.)).truncate().child(quote.label()))
                        .child(
                            icon_button(("aside-quote-remove", index), "close", tr("Remove"))
                                .xsmall()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if index < this.aside_quotes.len() {
                                        this.aside_quotes.remove(index);
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            chips
        });
        div().v_flex().flex_1().min_h_0().child(list).child(
            div()
                .v_flex()
                .flex_shrink_0()
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(border)
                .children(about)
                .children(quotes)
                .when(!agents.is_empty() || selected.is_some(), |v| {
                    v.child(responders)
                })
                .child(super::surfaces::input(&self.aside_input, cx).small())
                .child(actions),
        )
    }
}
