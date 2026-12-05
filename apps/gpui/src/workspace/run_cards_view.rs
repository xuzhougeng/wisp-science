//! A run's card under the call in the transcript that submitted or waits on
//! it, as the WebView's run card: its state in a word and an icon, where
//! and how long it ran, and what can be done with it now (ask aside, move
//! it to the background, cancel it, look through what it left on its SSH
//! host, open it in the Runs tab). Opening the call shows the run's command,
//! its remote folder and the last of its output. A run of the conversation
//! that no loaded call names, going or just ended, has a card of its own
//! placed by when it was made, as the WebView's standalone cards, which
//! shows all of that and can be dismissed once the run has ended. A card is
//! inline, not a layer, so it is not on the Escape stack.
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};

use super::{Workspace, chip, shell::icon_button, surfaces, tone_color};
use crate::{
    assets::icon,
    backend::receive,
    i18n::tr,
    panel::PanelTab,
    present,
    run_cards::{self, Action},
};

impl Workspace {
    pub(super) fn stored_run(&self, id: &str) -> Option<&wisp_dto::RunRecord> {
        self.state
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.run_cards.iter().find(|run| run.id == id))
            .or_else(|| self.run_details.record(id))
    }

    fn run_detail_open(&self, id: &str) -> bool {
        self.run_card_rows.iter().any(|(index, (run, _))| {
            run == id
                && self
                    .rows
                    .get(*index)
                    .is_some_and(|row| self.open_tools.contains(&present::tool_key(row, *index)))
        })
    }

    fn needs_run_detail(&self, id: &str) -> bool {
        !self
            .state
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.run_cards.iter().any(|run| run.id == id))
    }

    /// A fresh snapshot can evict a card which is already open from its recent
    /// window; older history pages can also restore expanded rows.
    pub(super) fn load_open_run_details(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .run_card_rows
            .values()
            .map(|(id, _)| id)
            .filter(|id| self.run_detail_open(id) && self.needs_run_detail(id))
            .cloned()
            .collect();
        for id in ids {
            self.load_run_detail(id, false, cx);
        }
    }

    /// Fetch only an opened historical card. Active records keep refreshing
    /// while open, even when the conversation itself has stopped polling.
    pub(super) fn load_run_detail(&mut self, id: String, refresh: bool, cx: &mut Context<Self>) {
        if !self.needs_run_detail(&id) {
            return;
        }
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        let Some(mut ticket) = self.run_details.begin(&id, refresh) else {
            return;
        };
        let mut reply = self
            .backend
            .conversation_run(project.clone(), session.clone(), id.clone());
        self.place_run_cards();
        cx.spawn(async move |this, cx| {
            loop {
                let result = receive(reply).await;
                let again = this
                    .update(cx, |this, cx| {
                        if !this.state.current(&selection)
                            || !this.run_details.finish(&id, ticket, result)
                        {
                            return false;
                        }
                        this.place_run_cards();
                        cx.notify();
                        this.run_details.refreshable(&id) && this.run_detail_open(&id)
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                let next = this
                    .update(cx, |this, cx| {
                        if !this.state.current(&selection)
                            || !this.run_detail_open(&id)
                            || !this.needs_run_detail(&id)
                        {
                            return None;
                        }
                        let ticket = this.run_details.refresh(&id, ticket)?;
                        this.place_run_cards();
                        cx.notify();
                        Some((
                            ticket,
                            this.backend.conversation_run(
                                project.clone(),
                                session.clone(),
                                id.clone(),
                            ),
                        ))
                    })
                    .ok()
                    .flatten();
                let Some((next_ticket, next_reply)) = next else {
                    break;
                };
                ticket = next_ticket;
                reply = next_reply;
            }
        })
        .detach();
    }

    pub(super) fn run_evidence_button(
        &self,
        id: impl Into<ElementId>,
        run: &wisp_dto::RunRecord,
        cx: &mut Context<Self>,
    ) -> Button {
        let pending = crate::papers::PendingEvidence::from_run(run);
        icon_button(id, "book", "Set as paper evidence")
            .xsmall()
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.use_in_paper(pending.clone(), window, cx);
            }))
    }
    /// Works out again which rows draw a run's card, and has the list
    /// measure again each row whose card came, went or changed shape.
    pub(super) fn place_run_cards(&mut self) {
        let runs = self
            .state
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.run_cards.as_slice())
            .unwrap_or_default();
        let running = self.state.snapshot.as_ref().is_some_and(|s| s.running);
        self.run_details.forget_recent(runs);
        let placed: std::collections::HashMap<usize, (String, u64)> = run_cards::placed(
            &self.rows,
            runs.iter().chain(self.run_details.records()),
            running,
        )
        .into_iter()
        .map(|(index, id)| {
            let record = self.stored_run(&id);
            let backgrounded = record.is_some_and(|run| {
                run_cards::backgrounded(run, self.backgrounded_runs.contains(&id))
            });
            let shape = run_cards::shape(record, backgrounded, self.run_environments.contains(&id));
            let shape = self.run_details.shape(&id, shape);
            (index, (id, shape))
        })
        .collect();
        // Runs no row names: a card of their own, by when they were made.
        let mut own: std::collections::HashMap<usize, Vec<(run_cards::Anchor, String, u64)>> =
            std::collections::HashMap::new();
        for (anchor, id) in run_cards::standalone(
            &self.rows,
            runs,
            placed.values().map(|(id, _)| id),
            &self.dismissed_runs,
            super::shell::unix_now(),
        ) {
            let record = runs.iter().find(|run| run.id == id);
            let backgrounded = record.is_some_and(|run| {
                run_cards::backgrounded(run, self.backgrounded_runs.contains(&id))
            });
            let shape = run_cards::shape(record, backgrounded, self.run_environments.contains(&id));
            own.entry(anchor.row())
                .or_default()
                .push((anchor, id, shape));
        }
        let changed: Vec<usize> = placed
            .iter()
            .filter(|(index, card)| self.run_card_rows.get(index) != Some(card))
            .map(|(index, _)| *index)
            .chain(
                self.run_card_rows
                    .keys()
                    .filter(|index| !placed.contains_key(index))
                    .copied(),
            )
            .chain(
                own.iter()
                    .filter(|(index, cards)| self.own_run_cards.get(index) != Some(cards))
                    .map(|(index, _)| *index),
            )
            .chain(
                self.own_run_cards
                    .keys()
                    .filter(|index| !own.contains_key(index))
                    .copied(),
            )
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        self.run_card_rows = placed;
        self.own_run_cards = own;
        for index in changed {
            if index < self.rows.len() {
                self.list.splice(index..index + 1, 1);
            }
        }
    }

    /// The cards of runs no row names that are drawn with the row at
    /// `index`: those above it and those below it.
    pub(super) fn own_run_cards_at(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let (mut above, mut below) = (Vec::new(), Vec::new());
        for (anchor, id, _) in self.own_run_cards.get(&index).into_iter().flatten() {
            let card = div()
                .w_full()
                .px_6()
                .py_1()
                .child(
                    div()
                        .v_flex()
                        .pt_2()
                        .rounded(cx.theme().radius)
                        .border_1()
                        .border_color(cx.theme().border)
                        // Nothing to open: what the call would show is shown.
                        .child(self.run_card(None, id, true, window, cx)),
                )
                .into_any_element();
            match anchor {
                run_cards::Anchor::Before(_) => above.push(card),
                run_cards::Anchor::After(_) => below.push(card),
            }
        }
        (above, below)
    }

    /// Puts away the card of its own of a run that has ended, while the
    /// window is open, as the WebView's dismiss does.
    fn dismiss_run_card(&mut self, run: String, cx: &mut Context<Self>) {
        self.dismissed_runs.insert(run);
        self.place_run_cards();
        cx.notify();
    }

    /// A run as a record row, the same in the transcript and the Runs tab:
    /// `flask`, its title, where it ran after it, its own state as a stamp
    /// (live while it goes on), how long it has run as the value (the call's
    /// own time, `fallback_ms`, when the run has none), and an icon button
    /// to ask aside about it. The caller adds its other actions and what
    /// the row opens to.
    pub(super) fn run_record_row(
        &self,
        key: &str,
        run: &wisp_dto::RunRecord,
        fallback_ms: Option<u64>,
        cx: &mut Context<Self>,
    ) -> surfaces::RecordRow {
        let (state, tone) = present::run_status(run);
        let mut row = surfaces::record_row(
            SharedString::from(format!("run-row-{key}")),
            if run.title.trim().is_empty() {
                tr("Run").to_owned()
            } else {
                run.title.clone()
            },
        )
        .icon("flask")
        .suffix(run.context_id.clone())
        .value_column();
        if let Some(ms) = present::run_elapsed_ms(run, super::shell::unix_now()).or(fallback_ms) {
            row = row.value(present::duration_label(ms));
        }
        if let Some(kind) = surfaces::StampKind::from_tone(tone) {
            row = row.stamp(kind, state);
        }
        let (asked, title) = (run.id.clone(), run.title.clone());
        row.action(
            surfaces::icon_action(
                SharedString::from(format!("run-row-ask-{key}")),
                "bubble",
                tr("Ask aside about this run, with its live state"),
                surfaces::IconTone::Faded,
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not a click on the row underneath.
                cx.stop_propagation();
                this.open_aside_about_run(asked.clone(), title.clone(), window, cx)
            })),
        )
    }

    /// The card of the run `id`: under the tool row at `index`, `open` when
    /// that row is unfolded, or with no row (`None`), a card of its own.
    pub(super) fn run_card(
        &self,
        index: Option<usize>,
        id: &str,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // What tells this card's controls apart from those of another.
        let key = index.map_or_else(|| format!("own-{id}"), |index| index.to_string());
        let muted = cx.theme().muted_foreground;
        let record = self.stored_run(id);
        // The state the row was saved with, when the record is not there.
        let status = record.map(|run| run.status.clone()).or_else(|| {
            self.rows
                .get(index?)
                .and_then(|row| row.run.as_ref())
                .map(|run| run.status.clone())
        });
        let status = status.unwrap_or_default();
        let (state, tone) = match record {
            Some(run) => present::run_status(run),
            None => present::run_state(&status, None),
        };
        let colour = tone_color(tone, cx);
        let backgrounded = record
            .is_some_and(|run| run_cards::backgrounded(run, self.backgrounded_runs.contains(id)));
        // Under its tool row, which already says its title, state and
        // time and holds Ask and Show in Runs, the card keeps only the rest.
        let under_row = index.is_some();
        let mut head = div().h_flex().gap_2();
        if under_row {
            head = head.child(div().flex_1());
        } else {
            head =
                head.child(icon(run_cards::status_icon(&status)).text_color(colour))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(
                        record.map_or_else(|| tr("Run").to_owned(), |run| run.title.clone()),
                    ))
                    .child(chip(state, tone, cx));
        }
        let actions = record.map_or_else(Vec::new, |run| run_cards::actions(run, backgrounded));
        if let Some(run) = record {
            head = head.child(self.run_evidence_button(
                SharedString::from(format!("run-card-paper-{key}")),
                run,
                cx,
            ));
        }
        for action in actions
            .into_iter()
            .filter(|action| !(under_row && matches!(action, Action::Ask)))
        {
            let wanted = id.to_owned();
            let title = record.map(|run| run.title.clone()).unwrap_or_default();
            head = head.child(match action {
                Action::Ask => icon_button(
                    SharedString::from(format!("run-card-ask-{key}")),
                    "bubble",
                    "Ask aside about this run, with its live state",
                )
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_aside_about_run(wanted.clone(), title.clone(), window, cx)
                })),
                Action::Background => icon_button(
                    SharedString::from(format!("run-card-background-{key}")),
                    "bell",
                    "Move to background and get a message when it ends",
                )
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.background_run(wanted.clone(), window, cx)
                })),
                Action::Cancel => icon_button(
                    SharedString::from(format!("run-card-cancel-{key}")),
                    "stop",
                    "Cancel run",
                )
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.cancel_run(wanted.clone(), false, window, cx)
                })),
                Action::ForceCancel => icon_button(
                    SharedString::from(format!("run-card-force-cancel-{key}")),
                    "ban",
                    "Force cancel: mark it cancelled without waiting for the host to confirm the stop",
                )
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.cancel_run(wanted.clone(), true, window, cx)
                })),
                Action::Review => icon_button(
                    SharedString::from(format!("run-card-review-{key}")),
                    "folder",
                    "Look through what it left on its host",
                )
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_run_review(wanted.clone(), title.clone(), window, cx)
                })),
            });
        }
        if !under_row {
            let wanted = id.to_owned();
            head = head.child(
                Button::new(SharedString::from(format!("show-run-{key}")))
                    .label(tr("Show in Runs"))
                    .xsmall()
                    .ghost()
                    .tooltip(tr(
                        "The run's whole output, log and clean-up in the Runs tab",
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.expanded_run = Some(wanted.clone());
                        this.show_panel_tab(PanelTab::Runs, window, cx);
                    })),
            );
        }
        // A card of its own goes once its run has ended and it is put away.
        if index.is_none() && run_cards::ended(&status) {
            let wanted = id.to_owned();
            head = head.child(
                icon_button(
                    SharedString::from(format!("run-card-dismiss-{key}")),
                    "close",
                    "Dismiss completed run card",
                )
                .xsmall()
                .on_click(
                    cx.listener(move |this, _, _, cx| this.dismiss_run_card(wanted.clone(), cx)),
                ),
            );
        }
        // Under its row it sits on the paper at the row's text edge.
        let mut card = div()
            .v_flex()
            .gap_1()
            .when(!under_row, |card| card.px_3().pb_2())
            .child(head);
        if open {
            if self.run_details.pending(id) && record.is_none() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(tr("Loading run details…")),
                );
            } else if let Some(error) = self.run_details.error(id) {
                let wanted = id.to_owned();
                card = card.child(
                    div()
                        .v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(error.to_owned()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("run-detail-retry-{key}")))
                                .label(tr("Retry"))
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.load_run_detail(wanted.clone(), true, cx);
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        let Some(run) = record else {
            return card.into_any_element();
        };
        card = card.child(
            div()
                .text_xs()
                .text_color(muted)
                .truncate()
                .child(run_cards::meta(run, super::shell::unix_now())),
        );
        if backgrounded {
            card = card.child(
                div()
                    .h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .child(icon("bell").text_color(cx.theme().info))
                    .child(tr(
                        "Running in the background. This conversation gets a message when it ends.",
                    )),
            );
        }
        // A run moving files says how far it has got.
        if let Some(progress) = crate::transfers::progress(run) {
            card = card.child(super::transfers_view::meter(&progress, cx));
        }
        if let Some(problem) = run
            .last_poll_error
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(crate::i18n::host(problem)),
            );
        }
        if open {
            if let Some(environment) =
                self.render_run_environment(run, &format!("card-{key}"), window, cx)
            {
                card = card.child(environment);
            }
            if let Some(workdir) = &run.remote_workdir {
                card = card.child(
                    div()
                        .h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(muted)
                        .child(tr("Remote workdir"))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(workdir.clone()),
                        ),
                );
            }
            card = card.child(
                surfaces::markdown(
                    SharedString::from(format!("run-card-output-{key}")),
                    present::run_output(run),
                    window,
                    cx,
                )
                .selectable(true),
            );
        }
        card.into_any_element()
    }

    /// The captured environment is read-only and shared by the transcript and
    /// Runs panel. Expanding it must also invalidate the virtual transcript row.
    pub(super) fn render_run_environment(
        &self,
        run: &wisp_dto::RunRecord,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let body = run_cards::environment(run)?;
        let open = self.run_environments.contains(&run.id);
        let wanted = run.id.clone();
        let mut section = div().v_flex().gap_1().child(
            div().h_flex().child(
                Button::new(SharedString::from(format!("run-env-toggle-{key}")))
                    .label(tr("Environment snapshot"))
                    .icon(super::shell::glyph(if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    }))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !this.run_environments.remove(&wanted) {
                            this.run_environments.insert(wanted.clone());
                        }
                        this.place_run_cards();
                        cx.notify();
                    })),
            ),
        );
        if open {
            section = section.child(
                surfaces::markdown(
                    SharedString::from(format!("run-env-body-{key}")),
                    body,
                    window,
                    cx,
                )
                .selectable(true),
            );
        }
        Some(section)
    }

    /// Ends a turn's wait on `run` without touching the run; the card says
    /// it goes on in the background until the next snapshot does.
    fn background_run(&mut self, run: String, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.state.selection();
        let Some(project) = selection.project.clone() else {
            return;
        };
        self.error = None;
        self.backgrounded_runs.insert(run.clone());
        self.place_run_cards();
        let chinese = crate::i18n::current() == crate::i18n::Locale::Zh;
        let reply = self.backend.background_run(project, run.clone(), chinese);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = result {
                    this.backgrounded_runs.remove(&run);
                    if this.state.current(&selection) {
                        this.error = Some(error);
                    }
                }
                if this.state.current(&selection) {
                    this.place_run_cards();
                    // The turn that waited ends with the next snapshots.
                    this.start_poll(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
