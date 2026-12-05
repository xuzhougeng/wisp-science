//! Native editor for the timer shown above the conversation's composer.
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable,
    button::{Button, ButtonVariants},
};

use super::{
    Workspace,
    shell::{error_banner, glyph},
    surfaces::{self, DialogWidth},
};
use crate::{backend::receive, i18n::tr, layers::Layer, schedules};

impl Workspace {
    pub(super) fn open_timer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.timer_busy {
            return;
        }
        let Some(row) = self.timer.clone().filter(|row| {
            !row.needs_transfer
                && Some(&row.project) == self.state.project.as_ref()
                && row.session.is_some()
                && row.session == self.state.session
        }) else {
            return;
        };
        for (field, value) in self.timer_fields.iter().zip([
            schedules::timer_interval(row.interval_secs),
            row.prompt.clone(),
        ]) {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.timer_editor.open(row);
        self.layers.open(Layer::ConversationTimer);
        // Escape works immediately, even if a terminal previously held focus.
        window.blur();
        cx.notify();
    }

    fn close_timer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layers.close(Layer::ConversationTimer);
        self.timer_editor.close();
        self.focus_composer(window, cx);
        cx.notify();
    }

    fn save_timer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.timer_busy || !self.layers.contains(Layer::ConversationTimer) {
            return;
        }
        let Some(row) = &self.timer_editor.row else {
            return;
        };
        if Some(&row.project) != self.state.project.as_ref() || row.session != self.state.session {
            return;
        }
        let (secs, prompt) = match schedules::timer_edit(
            &self.timer_fields[0].read(cx).value(),
            &self.timer_fields[1].read(cx).value(),
        ) {
            Ok(value) => value,
            Err(error) => {
                self.timer_editor.error = Some(error.into());
                cx.notify();
                return;
            }
        };
        let ticket = self.timer_editor.ticket();
        let selection = self.state.selection();
        let reply = self
            .backend
            .edit_conversation_timer(row.id.clone(), prompt, secs);
        self.timer_busy = true;
        self.timer_editor.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.timer_busy = false;
                if this
                    .timer_editor
                    .accepts(ticket, this.state.current(&selection))
                    && this.layers.contains(Layer::ConversationTimer)
                {
                    match result {
                        Ok(()) => this.close_timer_editor(window, cx),
                        Err(error) => this.timer_editor.error = Some(error),
                    }
                }
                this.load_timer(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_timer_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mut dialog = surfaces::dialog("conversation-timer", DialogWidth::Narrow, tr("Edit timer"))
            .gap_3()
            .close_on_click_outside(cx.listener(|this, _, window, cx| this.close_timer_editor(window, cx)))
            .child(div().text_xs().text_color(muted).child(tr("Interval (for example 30m, 2h or 1d)")))
            .child(surfaces::input(&self.timer_fields[0], cx).disabled(self.timer_busy))
            .child(div().text_xs().text_color(muted).child(tr("Prompt")))
            .child(div().h(px(128.)).child(surfaces::input(&self.timer_fields[1], cx).h_full().disabled(self.timer_busy)))
            .child(div().text_xs().text_color(muted).child(tr("Saving keeps the pause state and schedules the next firing one interval from now. Timers run while Wisp is open.")));
        if let Some(row) = &self.timer_editor.row {
            dialog = dialog.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(schedules::timer_line(
                        row,
                        chrono::Utc::now().timestamp(),
                        &chrono::Local,
                    )),
            );
        }
        if let Some(error) = &self.timer_editor.error {
            dialog = dialog.child(error_banner(error, cx));
        }
        dialog
            .action(
                Button::new("timer-edit-close")
                    .label(tr("Close"))
                    .small()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.close_timer_editor(window, cx)),
                    ),
            )
            .action(
                Button::new("timer-edit-save")
                    .icon(glyph("save"))
                    .label(if self.timer_busy {
                        tr("Saving…")
                    } else {
                        tr("Save")
                    })
                    .small()
                    .primary()
                    .disabled(self.timer_busy || self.timer_editor.row.is_none())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.save_timer_editor(window, cx)),
                    ),
            )
    }
}
