//! The research journey of the open project: a page that shows one month
//! of what happened, grouped by day, and lets the researcher add records
//! of their own.
use crate::i18n::{fill, tr};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, NaiveDate};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    input::InputState,
};
use wisp_dto::{ResearchJournalInput, ResearchRecap};

use super::{
    Workspace,
    shell::{error_banner, glyph, nav_row},
    surfaces::{self, DialogWidth},
};
use crate::{
    assets::icon,
    backend::receive,
    journey::{self, Month},
    layers::Layer,
    present::Tone,
};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

pub(super) enum OutputPreview {
    Image(std::sync::Arc<Image>),
    Table(Vec<Vec<String>>),
    Text(String),
}

#[cfg(test)]
mod tests {
    use super::OutputPreview;

    fn text(value: &str) -> wisp_dto::FileContent {
        wisp_dto::FileContent {
            path: "artifact-version:v1".into(),
            mime: "text/plain".into(),
            text: Some(value.into()),
            base64: None,
            truncated: false,
            total_bytes: None,
        }
    }

    #[test]
    fn journey_output_cards_keep_csv_quoting_and_bound_rows_and_columns() {
        let csv = format!(
            "gene,description,count,unit,extra\nBRCA1,\"a,b\",7,reads,hidden\n{}",
            "X,value,1,reads,hidden\n".repeat(15)
        );
        let OutputPreview::Table(rows) = OutputPreview::read("counts.csv", text(&csv)).unwrap()
        else {
            panic!("expected table");
        };
        assert_eq!(rows.len(), 7);
        assert!(rows.iter().all(|row| row.len() == 4));
        assert_eq!(rows[1], ["BRCA1", "a,b", "7", "reads"]);
        let OutputPreview::Table(rows) =
            OutputPreview::read("counts.TSV", text("gene\tcount\n基因\t8")).unwrap()
        else {
            panic!("expected TSV");
        };
        assert_eq!(rows[1], ["基因", "8"]);
    }

    #[test]
    fn journey_output_text_is_inert_bounded_and_invalid_images_are_reported() {
        let source = format!(
            "<script>not executed</script>\n{}",
            format!("{}\n", "🧬".repeat(180)).repeat(20)
        );
        let OutputPreview::Text(shown) = OutputPreview::read("method.md", text(&source)).unwrap()
        else {
            panic!("expected text");
        };
        assert!(shown.starts_with("<script>not executed</script>"));
        assert_eq!(shown.lines().count(), 7);
        assert!(shown.lines().all(|line| line.chars().count() <= 100));
        assert!(shown.ends_with('…'));
        let mut image = text("");
        image.mime = "image/png".into();
        image.base64 = Some("invalid base64 !!!".into());
        assert!(OutputPreview::read("figure.png", image).is_err());
    }
}

impl OutputPreview {
    fn read(title: &str, content: wisp_dto::FileContent) -> Result<Self, String> {
        use base64::Engine;
        if let Some(encoded) = content.base64 {
            let format = super::favorites_view::image_format(Some(&content.mime))
                .ok_or_else(|| tr("This kind of picture cannot be shown here.").to_owned())?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|e| e.to_string())?;
            return Ok(Self::Image(std::sync::Arc::new(Image::from_bytes(
                format, bytes,
            ))));
        }
        let text = content.text.unwrap_or_default();
        if let Some(table) = crate::files::table(title, &text) {
            return Ok(Self::Table(
                std::iter::once(table.header)
                    .chain(table.rows)
                    .take(7)
                    .map(|row| {
                        row.into_iter()
                            .take(4)
                            .map(|cell| journey::shorten(&cell, 48))
                            .collect()
                    })
                    .collect(),
            ));
        }
        Ok(Self::Text(
            text.lines()
                .take(7)
                .map(|line| journey::shorten(line, 100))
                .collect::<Vec<_>>()
                .join("\n"),
        ))
    }
}

impl Workspace {
    /// Opens the page on the current month of the open project.
    pub(super) fn open_journey(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.project.is_none() {
            return;
        }
        self.layers.close(Layer::Palette);
        self.layers.open(Layer::Journey);
        self.error = None;
        self.forget_journey_extras();
        self.journey_graph_shown = false;
        self.journey_search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.show_month(Month::containing(now(), &Local), window, cx);
    }

    pub(super) fn close_journey(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layers.close(Layer::Journey) {
            self.journey = None;
            self.forget_journey_extras();
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    /// Reads `month` of the open project's history. Only the answer to the
    /// latest request is shown.
    fn show_month(&mut self, month: Month, window: &mut Window, cx: &mut Context<Self>) {
        self.journey_browse = Default::default();
        self.read_journey(month, window, cx);
    }

    fn read_journey(&mut self, month: Month, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.journey_month = Some(month);
        self.journey = None;
        self.error = None;
        self.journey_previews.clear();
        self.journey_request += 1;
        let request = self.journey_request;
        let (from, until) = self.journey_browse.range(month, &Local);
        let reply = self.backend.journey(project.clone(), from, until);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if !this.journey_response_current(&project, request) {
                    return;
                }
                match result {
                    Ok(journey) => {
                        if this.journey_browse.day.is_none() {
                            this.journey_browse.mark_month(&journey, month, &Local);
                        }
                        // As in the WebView, the month's first output is
                        // traced unless one that is still there already is.
                        let chosen = this
                            .journey_output
                            .as_ref()
                            .and_then(|output| {
                                journey.entries.iter().find(|entry| entry.id == output.id)
                            })
                            .or_else(|| {
                                journey
                                    .entries
                                    .iter()
                                    .find(|entry| entry.kind == "artifact")
                            })
                            .cloned();
                        this.journey = Some(journey);
                        match chosen {
                            Some(entry) => this.trace_output(entry, cx),
                            None => {
                                this.journey_output = None;
                                this.journey_source = None;
                            }
                        }
                        this.load_journey_preview(cx);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Drops what the page read besides the month: the graph, the traced
    /// output and the run record, and closes what showed them.
    pub(super) fn forget_journey_extras(&mut self) {
        self.journey_request += 1;
        self.journey_previews.clear();
        self.journey_browse = Default::default();
        self.journey_graph = None;
        self.journey_edge = None;
        self.journey_output = None;
        self.journey_source = None;
        self.journey_run = None;
        self.layers.close(Layer::JourneyEdge);
        self.layers.close(Layer::JourneyRun);
    }

    fn journey_response_current(&self, project: &str, request: u64) -> bool {
        self.layers.contains(Layer::Journey)
            && self.state.project.as_deref() == Some(project)
            && self.journey_request == request
    }

    /// At most one card read is in flight for this history request. New
    /// searches or output limits change the next card, not the whole month.
    pub(super) fn load_journey_preview(&mut self, cx: &mut Context<Self>) {
        if !self.layers.contains(Layer::Journey)
            || self.journey_graph_shown
            || self.journey_previews.values().any(Option::is_none)
        {
            return;
        }
        let (Some(project), Some(history)) = (self.state.project.clone(), &self.journey) else {
            return;
        };
        let days = journey::days(history, &self.journey_search.read(cx).value(), &Local);
        let next = days
            .iter()
            .flat_map(|day| self.journey_browse.visible(day))
            .map(|(_, entry)| *entry)
            .find(|entry| {
                journey::has_preview(entry) && !self.journey_previews.contains_key(&entry.source_id)
            })
            .cloned();
        let Some(entry) = next else {
            return;
        };
        let version = entry.source_id.clone();
        let request = self.journey_request;
        self.journey_previews.insert(version.clone(), None);
        let reply = self
            .backend
            .journey_thumbnail(project.clone(), version.clone());
        cx.spawn(async move |this, cx| {
            let result = receive(reply)
                .await
                .and_then(|content| OutputPreview::read(&entry.title, content));
            let _ = this.update(cx, |this, cx| {
                if !this.journey_response_current(&project, request) {
                    return;
                }
                this.journey_previews.insert(version, Some(result));
                this.load_journey_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows the days, or the project's research graph read afresh.
    pub(super) fn show_journey_graph(
        &mut self,
        shown: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.journey_graph_shown = shown;
        self.journey_edge = None;
        self.layers.close(Layer::JourneyEdge);
        cx.notify();
        if !shown {
            self.load_journey_preview(cx);
            return;
        }
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let reply = self.backend.research_graph(project);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(graph) => this.journey_graph = Some(graph),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the details of one relation of the graph.
    pub(super) fn open_journey_edge(
        &mut self,
        edge: wisp_dto::ResearchEdge,
        cx: &mut Context<Self>,
    ) {
        self.journey_edge = Some(edge);
        self.layers.open(Layer::JourneyEdge);
        cx.notify();
    }

    /// Shows a record in place, loading lineage only for artifacts.
    fn trace_output(&mut self, entry: wisp_dto::ResearchJourneyEntry, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let version = entry.source_id.clone();
        let artifact = entry.kind == "artifact";
        let id = entry.id.clone();
        let request = self.journey_request;
        self.journey_output = Some(entry);
        self.journey_source = None;
        cx.notify();
        if !artifact {
            return;
        }
        let reply = self
            .backend
            .journey_source(project.clone(), version.clone());
        cx.spawn(async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                // Only the answer for the output still chosen is shown.
                if this.journey_response_current(&project, request)
                    && this
                        .journey_output
                        .as_ref()
                        .is_some_and(|output| output.id == id && output.source_id == version)
                {
                    this.journey_source = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Opens a run's record over the page.
    fn open_journey_run(&mut self, run: String, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.journey_run = Some((run.clone(), None));
        self.layers.open(Layer::JourneyRun);
        let reply = self.backend.journey_run(project, run.clone());
        cx.spawn(async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| match this.journey_run.as_mut() {
                Some((shown, record)) if *shown == run => {
                    *record = Some(result);
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
        cx.notify();
    }

    fn close_journey_run(&mut self, cx: &mut Context<Self>) {
        self.layers.close(Layer::JourneyRun);
        self.journey_run = None;
        cx.notify();
    }

    /// Leaves the page for a file of the project, shown in the Files panel.
    fn open_journey_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_journey(window, cx);
        self.reveal_file(path, window, cx);
        cx.notify();
    }

    fn open_journey_snapshot(
        &mut self,
        name: String,
        version: String,
        frame: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_journey(window, cx);
        if self.state.session.is_none()
            && let Some(project) = self.state.project.clone()
        {
            self.open_session(project, frame, window, cx);
        }
        self.open_snapshot(
            crate::centre::Snapshot {
                name,
                version,
                binding: None,
            },
            window,
            cx,
        );
    }

    /// Leaves the page for one of the project's conversations.
    fn open_journey_conversation(
        &mut self,
        frame: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.layers.close(Layer::Journey);
        self.journey = None;
        self.forget_journey_extras();
        self.open_session(project, frame, window, cx);
    }

    /// Drafts the recap of the local day `[from, until)` again, or for the
    /// first time, and shows the month with it.
    fn draft_recap(&mut self, from: i64, until: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.recap_drafting = Some(from);
        self.error = None;
        let reply = self.backend.draft_recap(project, from, until);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.recap_drafting = None;
                match result {
                    Ok(Some(_)) => this.reload_journey(window, cx),
                    Ok(None) => {
                        this.error = Some(
                            tr("Nothing was recorded that day, so there is nothing to recap.")
                                .to_owned(),
                        )
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Confirms or dismisses a recap as it is.
    fn review_recap(
        &mut self,
        recap: &ResearchRecap,
        status: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        self.error = None;
        let reply = self
            .backend
            .update_recap(project, journey::reviewed(recap, status));
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => this.reload_journey(window, cx),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the form on a recap, filled with what it says now.
    fn edit_recap(&mut self, recap: &ResearchRecap, window: &mut Window, cx: &mut Context<Self>) {
        let values = [
            recap.headline.clone(),
            journey::as_lines(&recap.done),
            journey::as_lines(&recap.findings),
            journey::as_lines(&recap.issues),
            journey::as_lines(&recap.next),
        ];
        for (field, value) in self.recap_fields.iter().zip(values) {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.recap_editing = Some(recap.id.clone());
        self.layers.open(Layer::RecapForm);
        self.recap_fields[0].update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Keeps the changed recap, as it stands otherwise.
    fn save_recap(&mut self, recap: &ResearchRecap, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let [headline, done, findings, issues, next] =
            [0, 1, 2, 3, 4].map(|at| self.recap_fields[at].read(cx).value().to_string());
        let edit = wisp_dto::ResearchRecapEdit {
            id: recap.id.clone(),
            status: recap.status.clone(),
            headline: headline.trim().to_owned(),
            done: journey::from_lines(&recap.done, &done),
            findings: journey::from_lines(&recap.findings, &findings),
            issues: journey::from_lines(&recap.issues, &issues),
            next: journey::from_lines(&recap.next, &next),
        };
        self.error = None;
        let reply = self.backend.update_recap(project, edit);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => {
                        this.recap_editing = None;
                        this.layers.close(Layer::RecapForm);
                        this.reload_journey(window, cx);
                    }
                    // The form stays with what was typed.
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn recap_form(&self, recap: &ResearchRecap, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let label = |text: &'static str| div().text_xs().text_color(muted).child(text);
        let list = |field: &Entity<InputState>| {
            div()
                .h(px(72.))
                .child(super::surfaces::input(field, cx).h_full())
        };
        let saved = recap.clone();
        div()
            .v_flex()
            .gap_1()
            .child(label(tr("Headline")))
            .child(super::surfaces::input(&self.recap_fields[0], cx).small())
            .child(label(tr("Done, one a line")))
            .child(list(&self.recap_fields[1]))
            .child(label(tr("Found, one a line")))
            .child(list(&self.recap_fields[2]))
            .child(label(tr("In the way, one a line")))
            .child(list(&self.recap_fields[3]))
            .child(label(tr("Next, one a line")))
            .child(list(&self.recap_fields[4]))
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .pt_1()
                    .child(
                        Button::new("recap-save")
                            .label(tr("Save"))
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.save_recap(&saved, window, cx)
                            })),
                    )
                    .child(
                        Button::new("recap-cancel")
                            .label(tr("Cancel"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.recap_editing = None;
                                this.layers.close(Layer::RecapForm);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn reload_journey(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(month) = self.journey_month {
            self.read_journey(month, window, cx);
        }
    }

    /// A day's recap: how it stands, its headline, what it says in each
    /// section, and its review buttons.
    fn recap_card(&self, index: usize, recap: &ResearchRecap, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let (status, tone) = journey::recap_status(&recap.status);
        let mut head = div()
            .h_flex()
            .gap_2()
            .child(super::surfaces::status(status, tone, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(recap.headline.clone()),
            );
        if recap.status != "confirmed" {
            let confirmed = recap.clone();
            head = head.child(
                Button::new(("recap-confirm", index))
                    .label(tr("Confirm"))
                    .xsmall()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.review_recap(&confirmed, "confirmed", window, cx)
                    })),
            );
        }
        let edited = recap.clone();
        head = head.child(
            Button::new(("recap-edit", index))
                .label(tr("Change"))
                .xsmall()
                .ghost()
                .on_click(
                    cx.listener(move |this, _, window, cx| this.edit_recap(&edited, window, cx)),
                ),
        );
        let dismissed = recap.clone();
        head = head.child(
            Button::new(("recap-dismiss", index))
                .label(tr("Dismiss"))
                .xsmall()
                .ghost()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.review_recap(&dismissed, "dismissed", window, cx)
                })),
        );
        let mut card = div()
            .v_flex()
            .gap_2()
            .p_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .child(head);
        if self.layers.contains(Layer::RecapForm)
            && self.recap_editing.as_deref() == Some(recap.id.as_str())
        {
            return card.child(self.recap_form(recap, cx));
        }
        for (label, items) in journey::recap_sections(recap) {
            let mut section = div()
                .v_flex()
                .gap_0p5()
                .child(div().text_xs().text_color(muted).child(label));
            for item in items {
                section = section.child(div().text_sm().child(format!("• {item}")));
            }
            card = card.child(section);
        }
        card.child(div().text_xs().text_color(muted).child(fill(
            tr("Drafted by {} from this day's records."),
            &[&recap.model],
        )))
    }

    fn open_journal_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.open(Layer::JournalForm);
        self.error = None;
        for field in &self.journal_fields {
            field.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let date = self
            .journey_browse
            .day
            .unwrap_or_else(|| Local::now().date_naive());
        self.journal_fields[2].update(cx, |input, cx| {
            input.set_value(date.to_string(), window, cx)
        });
        self.journal_fields[0].update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Saves the record on its chosen local day and shows its month.
    fn save_journal_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.layers.contains(Layer::JournalForm) {
            return;
        }
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let text = |index: usize| self.journal_fields[index].read(cx).value().to_string();
        let at = match journey::journal_date(&text(2), &Local) {
            Ok(at) => at,
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
                return;
            }
        };
        let request = self.journey_request;
        let reply = self.backend.add_journal_entry(
            project.clone(),
            ResearchJournalInput {
                title: text(0),
                body: text(1),
                category: self.journal_category.to_owned(),
                occurred_at: at,
            },
        );
        self.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.journey_response_current(&project, request)
                    || !this.layers.contains(Layer::JournalForm)
                {
                    return;
                }
                match result {
                    Ok(_) => {
                        this.layers.close(Layer::JournalForm);
                        this.show_month(Month::containing(at, &Local), window, cx);
                    }
                    // A refused record keeps the form and what was typed.
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn journal_form(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut kinds = div().h_flex().gap_1();
        for (category, label) in journey::CATEGORIES {
            kinds = kinds.child(
                Button::new(SharedString::from(format!("journal-kind-{category}")))
                    .label(tr(label))
                    .xsmall()
                    .selected(self.journal_category == category)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.journal_category = category;
                        cx.notify();
                    })),
            );
        }
        div()
            .v_flex()
            .gap_2()
            .p_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .child(div().text_sm().child(tr("Add a record")))
            .child(div().text_xs().text_color(muted).child(tr(
                "Record what happened on a date you choose. These notes are written by you.",
            )))
            .child(kinds)
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("Date (YYYY-MM-DD)")),
            )
            .child(super::surfaces::input(&self.journal_fields[2], cx).small())
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("What happened, in a line")),
            )
            .child(super::surfaces::input(&self.journal_fields[0], cx).small())
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("Details, if any")),
            )
            .child(
                div()
                    .h(px(120.))
                    .child(super::surfaces::input(&self.journal_fields[1], cx).h_full()),
            )
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Button::new("journal-save")
                            .label(tr("Save"))
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_journal_entry(window, cx)
                            })),
                    )
                    .child(
                        Button::new("journal-cancel")
                            .label(tr("Cancel"))
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.layers.close(Layer::JournalForm);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn journey_calendar(&self, month: Month, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().primary;
        let hover = cx.theme().list_hover;
        let today = Local::now().date_naive();
        let mut grid = div().v_flex().gap_0p5().px_1().py_2();
        grid = grid.child(
            div()
                .h_flex()
                .gap_0p5()
                .children(crate::calendar::WEEKDAYS.map(|day| {
                    div()
                        .w(px(32.))
                        .text_xs()
                        .text_center()
                        .text_color(muted)
                        .child(tr(day))
                })),
        );
        for week in crate::calendar::weeks(month) {
            let mut row = div().h_flex().gap_0p5();
            for day in week {
                let Some(day) = day else {
                    row = row.child(div().w(px(32.)));
                    continue;
                };
                let date = NaiveDate::from_ymd_opt(month.year, month.month, day).unwrap();
                let chosen = self.journey_browse.day == Some(date);
                let marked = self.journey_browse.marks[day as usize] > 0;
                row = row.child(
                    div()
                        .id(("journey-calendar-day", day as usize))
                        .w(px(32.))
                        .h(px(34.))
                        .v_flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .border_1()
                        .border_color(if chosen || date == today {
                            accent
                        } else {
                            gpui::transparent_black()
                        })
                        .when(chosen, |cell| cell.bg(accent.opacity(0.12)))
                        .hover(move |style| style.bg(hover))
                        .cursor_pointer()
                        .child(div().text_xs().child(day.to_string()))
                        .child(div().size(px(3.)).rounded_full().bg(if marked {
                            accent
                        } else {
                            gpui::transparent_black()
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.journey_browse.day = Some(date);
                            this.journey = None;
                            this.journey_search
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.reload_journey(window, cx);
                        })),
                );
            }
            grid = grid.child(row);
        }
        if self.journey_browse.day.is_some() {
            grid = grid.child(
                Button::new("journey-full-month")
                    .label(tr("Show full month"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_month(month, window, cx);
                    })),
            );
        }
        grid.child(
            div()
                .text_xs()
                .text_color(muted)
                .pt_1()
                .child(tr("Dates follow this computer's time zone.")),
        )
    }

    fn journey_preview_card(&self, entry: &wisp_dto::ResearchJourneyEntry, cx: &App) -> Div {
        let body = div().max_h(px(170.)).overflow_hidden().py_2();
        match self
            .journey_previews
            .get(&entry.source_id)
            .and_then(Option::as_ref)
        {
            Some(Ok(OutputPreview::Image(picture))) => body.child(
                img(picture.clone())
                    .w_full()
                    .h(px(150.))
                    .object_fit(ObjectFit::Contain),
            ),
            Some(Ok(OutputPreview::Table(rows))) => {
                body.v_flex().children(rows.iter().map(|row| {
                    div()
                        .h_flex()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .children(row.iter().map(|cell| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_1()
                                .text_xs()
                                .truncate()
                                .child(cell.clone())
                        }))
                }))
            }
            Some(Ok(OutputPreview::Text(text))) => body.text_xs().child(text.clone()),
            Some(Err(error)) => body
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(fill(
                    tr("Preview unavailable: {}"),
                    &[&crate::i18n::host(error)],
                )),
            None => body
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(tr("Loading…")),
        }
    }

    pub(super) fn render_journey(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let hover = cx.theme().list_hover;
        let month = self
            .journey_month
            .unwrap_or_else(|| Month::containing(now(), &Local));
        let this_month = Month::containing(now(), &Local);
        let project_name = self
            .state
            .project
            .as_ref()
            .and_then(|id| self.projects.iter().find(|project| &project.id == id))
            .map(|project| project.name.clone())
            .unwrap_or_default();

        // The rail scrolls when it runs past a short window.
        let side = div()
            .id("journey-rail")
            .v_flex()
            .w(px(260.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(
                nav_row("journey-back", "arrow-left", tr("Back"), false, true, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.close_journey(window, cx))),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .pt_3()
                    .child(surfaces::title(tr("Research journey")))
                    // What the page is for, a tooltip away, not a paragraph
                    // in the rail.
                    .child(surfaces::help(
                        "journey-help",
                        tr(
                            "What happened in this project, day by day: what you asked, runs, files, \
                     decisions, and what you wrote down yourself.",
                        ),
                        cx,
                    )),
            )
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(project_name),
            )
            // By day or as a graph of relations: one segmented choice.
            .child(
                div().px_1().pt_2().pb_2().child(surfaces::segmented(
                    [
                        surfaces::segment(
                            "journey-by-day",
                            "calendar",
                            tr("By day"),
                            !self.journey_graph_shown,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_journey_graph(false, window, cx)
                        }))
                        .into_any_element(),
                        surfaces::segment(
                            "journey-relationships",
                            "share",
                            tr("Relationships"),
                            self.journey_graph_shown,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_journey_graph(true, window, cx)
                        }))
                        .into_any_element(),
                    ],
                    cx,
                )),
            )
            // The month, as a fact between its arrows; this month a click
            // away.
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_0p5()
                    .px_1()
                    .child(
                        surfaces::icon_action(
                            "journey-previous",
                            "chevron-left",
                            tr("Earlier month"),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_month(month.previous(), window, cx)
                        })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_flex()
                            .justify_center()
                            .child(surfaces::fact(month.label(), cx).text_color(cx.theme().foreground)),
                    )
                    .child(
                        surfaces::icon_action(
                            "journey-next",
                            "chevron-right",
                            tr("Later month"),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        // There is nothing after the present.
                        .disabled(month == this_month)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_month(month.next(), window, cx)
                        })),
                    )
                    .child(
                        surfaces::icon_action(
                            "journey-today",
                            "calendar",
                            tr("This month"),
                            surfaces::IconTone::Faded,
                            cx,
                        )
                        .disabled(month == this_month)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_month(this_month, window, cx)
                        })),
                    ),
            )
            .child(
                div().pt_2().child(
                    surfaces::field(cx).child(
                        surfaces::input(&self.journey_search, cx)
                            .small()
                            .appearance(false)
                            .prefix(icon("search").text_color(muted)),
                    ),
                ),
            )
            .child(
                div().px_1().pt_2().child(
                    surfaces::outlined_action("journey-add", "plus", tr("Add a record"), cx)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_journal_form(window, cx)),
                        ),
                ),
            )
            .when(!self.journey_graph_shown, |side| side.child(self.journey_calendar(month, cx)));

        if self.journey_graph_shown {
            return div()
                .h_flex()
                .size_full()
                .child(side)
                .child(self.render_journey_graph(cx));
        }

        // The records in a reading column centred in the page.
        let mut body = div()
            .v_flex()
            .w_full()
            .max_w(px(surfaces::READING_WIDTH))
            .mx_auto()
            .p_6()
            .gap_3();
        if let Some(error) = &self.error {
            body = body.child(error_banner(error, cx));
        }
        if self.layers.contains(Layer::JournalForm) {
            body = body.child(div().w(px(560.)).child(self.journal_form(cx)));
        }
        let scroller = |body: Div| {
            div()
                .id("journey-body")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .child(body)
        };
        let Some(history) = &self.journey else {
            return div().h_flex().size_full().child(side).child(scroller(
                body.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(if self.error.is_some() {
                            ""
                        } else {
                            tr("Loading…")
                        }),
                ),
            ));
        };
        let filter = self.journey_search.read(cx).value().to_string();
        let days = journey::days(history, &filter, &Local);
        let shown = days.iter().map(|day| day.entries.len()).sum();
        if let Some(date) = self.journey_browse.day {
            body = body.child(surfaces::title(date.to_string()));
        }
        body = body.child(div().text_xs().text_color(muted).child(
            if self.journey_browse.day.is_some() && history.entries.is_empty() {
                tr("Nothing is recorded for this day.").to_owned()
            } else {
                journey::summary(history, shown)
            },
        ));
        for (day_index, day) in days.iter().enumerate() {
            let recap = journey::recap_for(history, day.date, &Local);
            let (from, until) = journey::day_range(day.date, &Local);
            let drafting = self.recap_drafting == Some(from);
            // The day: a faded heading, its date as a fact; drafting its
            // recap is an icon and a word at its right.
            let header = div()
                .h_flex()
                .items_center()
                .gap_2()
                .pt_3()
                .pb_1()
                .child(surfaces::fact(day.label.clone(), cx))
                .child(div().flex_1())
                .child(
                    surfaces::labelled_action(
                        ("recap-draft", day_index),
                        "square-pen",
                        match (drafting, recap.is_some()) {
                            (true, _) => tr("Drafting…"),
                            (false, true) => tr("Draft again"),
                            (false, false) => tr("Draft a recap"),
                        },
                        surfaces::IconSize::Inline,
                        surfaces::IconTone::Faded,
                        cx,
                    )
                    .disabled(self.recap_drafting.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.draft_recap(from, until, window, cx)
                    })),
                );
            let mut group = div().v_flex().gap_1().child(header);
            if let Some(recap) = recap {
                group = group.child(self.recap_card(day_index, recap, cx));
            }
            // Its records: when, the kind's icon (no word), what happened
            // and the first line of what it says, its state as a stamp.
            let mut rows = Vec::new();
            for (entry_index, (time, entry)) in
                self.journey_browse.visible(day).into_iter().enumerate()
            {
                let mut row = surfaces::record_row(
                    ("journey-entry", day_index * 10_000 + entry_index),
                    crate::present::title_line(&entry.title),
                )
                .time(time.clone())
                .icon(journey::kind_icon(&entry.kind));
                let detail = entry.summary.lines().next().unwrap_or_default().trim();
                if !detail.is_empty() {
                    row = row.suffix(detail.to_owned());
                }
                if let Some(status) = journey::status_label(entry) {
                    row = match surfaces::StampKind::from_tone(journey::status_tone(entry)) {
                        Some(kind) => row.stamp(kind, status),
                        None => row.suffix(status),
                    };
                }
                if journey::has_preview(entry) {
                    let output = (*entry).clone();
                    row = row.below(Some(
                        div()
                            .id(SharedString::from(format!(
                                "journey-preview-{}",
                                entry.source_id
                            )))
                            .cursor_pointer()
                            .child(self.journey_preview_card(entry, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trace_output(output.clone(), cx)
                            }))
                            .into_any_element(),
                    ));
                }
                // A conversation remains a direct link; all other records
                // can be read without losing the current day or filter.
                if entry.kind != "session" {
                    let traced = (*entry).clone();
                    let chosen = self
                        .journey_output
                        .as_ref()
                        .is_some_and(|output| output.id == entry.id);
                    row =
                        row.cursor_pointer()
                            .when(chosen, |row| row.bg(hover))
                            .hover(move |style| style.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trace_output(traced.clone(), cx)
                            }));
                } else if let (Some(project), Some(frame)) =
                    (self.state.project.clone(), entry.frame_id.clone())
                {
                    row = row
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.layers.close(Layer::Journey);
                            this.journey = None;
                            this.open_session(project.clone(), frame.clone(), window, cx);
                        }));
                }
                rows.push(row);
            }
            if !rows.is_empty() {
                group = group.child(surfaces::record_group(rows, cx));
            }
            let output_count = day
                .entries
                .iter()
                .filter(|(_, entry)| entry.kind == "artifact")
                .count();
            if output_count > self.journey_browse.limit(day.date) {
                let date = day.date;
                group = group.child(
                    Button::new(("journey-more-outputs", day_index))
                        .label(tr("Show more outputs"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.journey_browse.more(date);
                            this.load_journey_preview(cx);
                            cx.notify();
                        })),
                );
            }
            body = body.child(group);
        }
        div()
            .h_flex()
            .size_full()
            .child(side)
            .child(scroller(body))
            .child(self.journey_source_panel(cx))
    }

    /// Where the traced output came from, as the WebView's source details
    /// show it: its version, the data its run read, the run itself, and
    /// the way to the output, the run's record and the conversation.
    fn journey_source_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        // The page's right margin, drawn as the side panel is: its frame,
        // a header, sections in faded caption, the panel's inset.
        let frame = surfaces::side_panel(cx).w(px(300.)).flex_shrink_0();
        let mut panel = div()
            .id("journey-source")
            .v_flex()
            .flex_1()
            .min_h_0()
            .px_3()
            .pb_3()
            .gap_2()
            .overflow_y_scroll();
        let header = surfaces::panel_header(
            if self
                .journey_output
                .as_ref()
                .is_some_and(|entry| entry.kind != "artifact")
            {
                tr("Record details")
            } else {
                tr("Source details")
            },
            None,
            cx,
        );
        let Some(output) = &self.journey_output else {
            return frame.child(header).child(surfaces::panel_empty(
                tr("Choose an output or a record to see its details."),
                cx,
            ));
        };
        if output.kind != "artifact" {
            panel = panel
                .child(div().text_sm().child(output.title.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(journey::record_stamp(output, &Local)),
                )
                .child(div().text_sm().child(output.summary.clone()));
            if let Some(added) = journey::added_later(output, &Local) {
                panel = panel.child(div().text_xs().text_color(muted).child(added));
            }
            panel = panel.child(div().text_xs().text_color(muted).child(if output.manual {
                tr("This entry was added by the researcher.")
            } else {
                tr("Related evidence is available in Relationships.")
            }));
            if output.kind == "run" {
                let run = output.source_id.clone();
                panel = panel.child(
                    Button::new("journey-record-run")
                        .icon(glyph("terminal"))
                        .label(tr("View run record"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_journey_run(run.clone(), cx)
                        })),
                );
            }
            if let Some(frame) = output.frame_id.clone() {
                if output.kind == "archive" {
                    let frame = frame.clone();
                    panel = panel.child(
                        Button::new("journey-record-archive")
                            .icon(glyph("archive"))
                            .label(tr("View the archive"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_journey_conversation(frame.clone(), window, cx);
                                this.open_frozen_research_archive(window, cx);
                            })),
                    );
                }
                panel = panel.child(
                    Button::new("journey-record-conversation")
                        .icon(glyph("chat"))
                        .label(tr("Open the conversation"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_journey_conversation(frame.clone(), window, cx);
                        })),
                );
            }
            return frame.child(header).child(panel);
        }
        let heading = |text: &'static str, glyph_name: &str| {
            surfaces::panel_section(text, cx)
                .h_flex()
                .items_center()
                .gap_1()
                .child(icon(glyph_name).text_color(muted))
        };
        panel = panel
            .child(div().text_sm().child(output.title.clone()))
            .child(div().text_xs().text_color(muted).child(format!(
                "{} · {}",
                journey::local_moment(output.occurred_at, &Local),
                fill(tr("Version {}"), &[&output.version_number.unwrap_or(1)])
            )));
        if !output.summary.trim().is_empty() {
            panel = panel.child(div().text_xs().child(output.summary.clone()));
        }
        match &self.journey_source {
            None => {
                panel = panel.child(div().text_xs().text_color(muted).child(tr("Reading…")));
            }
            Some(Err(error)) => {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(error)),
                );
            }
            Some(Ok(found)) => {
                panel = panel.child(heading(tr("Input data"), "database"));
                if found.source.inputs.is_empty() {
                    panel = panel.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(tr("No inputs recorded")),
                    );
                }
                for (index, input) in found.source.inputs.iter().enumerate() {
                    let path = found.input_paths.get(index).cloned().flatten();
                    let saved = found.input_snapshots.get(index).cloned().flatten();
                    let title = input.title.clone();
                    let name: AnyElement = match (saved, path) {
                        (Some((version, frame)), _) => Button::new(("journey-input", index))
                            .label(title.clone())
                            .xsmall()
                            .ghost()
                            .tooltip(tr("Snapshot"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_journey_snapshot(
                                    title.clone(),
                                    version.clone(),
                                    frame.clone(),
                                    window,
                                    cx,
                                )
                            }))
                            .into_any_element(),
                        (_, Some(path)) => Button::new(("journey-input", index))
                            .label(input.title.clone())
                            .xsmall()
                            .ghost()
                            .tooltip(tr("Open this file in the Files panel"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_journey_file(path.clone(), window, cx)
                            }))
                            .into_any_element(),
                        _ => div()
                            .text_xs()
                            .truncate()
                            .child(input.title.clone())
                            .into_any_element(),
                    };
                    panel = panel.child(
                        div().v_flex().child(name).child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(journey::input_detail(input)),
                        ),
                    );
                }
                let (run_title, run_lines) = journey::source_run_lines(&found.source, &Local);
                panel = panel
                    .child(heading(tr("Experiment"), "flask"))
                    .child(div().text_xs().child(run_title));
                for line in run_lines {
                    panel = panel.child(div().text_xs().text_color(muted).child(line));
                }
                if let Some(run) = found.source.run_id.clone() {
                    panel = panel.child(
                        Button::new("journey-run-record")
                            .icon(glyph("flask"))
                            .label(tr("View run record"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_journey_run(run.clone(), cx)
                            })),
                    );
                }
                let path = found.path.clone().filter(|_| !output.source_discarded);
                let saved = found.snapshot.clone().filter(|_| !output.source_discarded);
                let available = saved.is_some() || path.is_some();
                let title = output.title.clone();
                panel = panel.child(
                    Button::new("journey-open-output")
                        .icon(glyph("external-link"))
                        .label(if available {
                            tr("Open output")
                        } else {
                            tr("Source unavailable")
                        })
                        .xsmall()
                        .ghost()
                        .disabled(!available)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some((version, frame)) = saved.clone() {
                                this.open_journey_snapshot(
                                    title.clone(),
                                    version,
                                    frame,
                                    window,
                                    cx,
                                )
                            } else if let Some(path) = path.clone() {
                                this.open_journey_file(path, window, cx)
                            }
                        })),
                );
            }
        }
        if let Some(frame) = output.frame_id.clone() {
            panel = panel.child(
                Button::new("journey-output-conversation")
                    .icon(glyph("chat"))
                    .label(tr("Open the conversation"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_journey_conversation(frame.clone(), window, cx)
                    })),
            );
        }
        frame.child(header).child(panel)
    }

    /// A run's record over the page: how it ended, where it ran, when, its
    /// command, and the last of what it wrote.
    pub(super) fn render_journey_run(
        &self,
        (_, record): &(
            String,
            Option<Result<wisp_server::desktop::JourneyRun, String>>,
        ),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mut card = surfaces::dialog("journey-run", DialogWidth::Regular, tr("Run record"))
            .close_on_click_outside(cx.listener(|this, _, _, cx| this.close_journey_run(cx)))
            .action(
                Button::new("journey-run-close")
                    .label(tr("Close"))
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.close_journey_run(cx))),
            );
        let run = match record {
            None => return card.child(div().text_sm().text_color(muted).child(tr("Reading…"))),
            Some(Err(error)) => {
                return card.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(error)),
                );
            }
            Some(Ok(run)) => run,
        };
        let not_recorded = || tr("Not recorded").to_owned();
        let moment = |at: Option<i64>| {
            at.map(|at| journey::local_moment(at, &Local))
                .unwrap_or_else(not_recorded)
        };
        let tone = match run.status.as_str() {
            "succeeded" => Tone::Success,
            "failed" | "lost" => Tone::Danger,
            _ => Tone::Neutral,
        };
        let fact = |label: &'static str, value: String| {
            div()
                .h_flex()
                .gap_2()
                .text_xs()
                .child(div().w(px(150.)).text_color(muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        let text = |label: &'static str, value: &Option<String>, empty: &'static str| {
            let block = div()
                .v_flex()
                .gap_1()
                .pt_1()
                .child(div().text_xs().text_color(muted).child(label));
            match value.as_deref().filter(|value| !value.trim().is_empty()) {
                Some(value) => block.child(
                    div()
                        .p_2()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(value.to_owned()),
                ),
                None => block.child(div().text_xs().text_color(muted).child(empty)),
            }
        };
        card = card
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_sm().child(run.title.clone()))
                    .child(super::surfaces::status(
                        journey::run_status(&run.status),
                        tone,
                        cx,
                    )),
            )
            .child(fact(tr("Execution context"), run.context.clone()))
            .child(fact(
                tr("Exit code"),
                run.exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(not_recorded),
            ))
            .child(fact(tr("Started (local time)"), moment(run.started_at)))
            .child(fact(tr("Ended (local time)"), moment(run.ended_at)))
            .child(text(tr("Command"), &run.command, tr("No command recorded")))
            .child(text(
                tr("Standard output · log tail"),
                &run.stdout_tail,
                tr("No standard output recorded"),
            ))
            .child(text(
                tr("Standard error · log tail"),
                &run.stderr_tail,
                tr("No standard error recorded"),
            ));
        card
    }
}
