//! What the model is sent for the open conversation: a dialog that lists
//! the saved working set row by row, with how much of it each row is, under
//! the WebView's context usage: the latest request kind by kind, tools
//! included, while the host has it.
use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Disableable, Sizable, StyledExt, button::Button};

use super::{
    Workspace,
    shell::{error_banner, glyph, icon_button},
    surfaces::{self, DialogWidth},
};
use crate::{
    backend::receive,
    controls::compact,
    layers::Layer,
    model_view::{self, Geometry, Holds, Placement},
};
use wisp_server::desktop::SentContext;

#[derive(Clone, Copy)]
struct PanelDrag {
    resize: bool,
}

pub(super) struct MovingPanel {
    id: EntityId,
    start: Point<Pixels>,
    rect: Geometry,
    before: Placement,
}

struct PanelGhost;
impl Render for PanelGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

fn viewport(window: &Window) -> [f32; 2] {
    let size = window.viewport_size();
    [f32::from(size.width), f32::from(size.height)]
}

/// A kind's share as a thin bar, filled in the accent colour.
fn share_bar(percent: usize, cx: &App) -> Div {
    div()
        .flex_1()
        .h(px(4.))
        .rounded(px(2.))
        .bg(cx.theme().muted)
        .child(
            div()
                .h_full()
                .w(relative(percent.min(100) as f32 / 100.))
                .rounded(px(2.))
                .bg(cx.theme().primary),
        )
}

impl Workspace {
    pub(super) fn load_model_view_placement(&self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self.backend.preference(model_view::PANEL_GEOMETRY);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(value) = receive(reply).await {
                let _ = this.update(cx, |this, cx| {
                    this.model_view_placement.restore(value.as_deref());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn finish_model_view_drag(&mut self, cx: &mut Context<Self>) {
        if self.model_view_drag.take().is_none() {
            return;
        }
        self.layers.close(Layer::ModelViewDrag);
        if let Some(value) = self.model_view_placement.encode() {
            let ticket = self.model_view_request.ticket();
            let reply = self
                .backend
                .set_preference(model_view::PANEL_GEOMETRY, value);
            cx.spawn(async move |this, cx| {
                if let Err(error) = receive(reply).await {
                    let _ = this.update(cx, |this, cx| {
                        if this.model_view_request.accepts(
                            ticket,
                            true,
                            this.layers.contains(Layer::ModelView),
                        ) {
                            this.model_view_error = Some(error);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn cancel_model_view_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.model_view_drag.take() {
            self.model_view_placement = drag.before;
        }
        self.layers.close(Layer::ModelViewDrag);
        cx.stop_active_drag(window);
        cx.notify();
    }

    fn model_view_drag_handle(
        &self,
        id: &'static str,
        rect: Geometry,
        resize: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let weak = cx.entity().downgrade();
        div()
            .id(id)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| {
                    this.model_view_press = Some(event.position);
                }),
            )
            .on_drag(PanelDrag { resize }, move |_, _, window, cx| {
                let released = weak.clone();
                let ghost = cx.new(|cx| {
                    let id = cx.entity_id();
                    cx.on_release(move |_, cx| {
                        let _ = released.update(cx, |this, cx| {
                            if this
                                .model_view_drag
                                .as_ref()
                                .is_some_and(|drag| drag.id == id)
                            {
                                this.finish_model_view_drag(cx);
                            }
                        });
                    })
                    .detach();
                    PanelGhost
                });
                let _ = weak.update(cx, |this, cx| {
                    let start = this
                        .model_view_press
                        .take()
                        .unwrap_or(window.mouse_position());
                    let delta = window.mouse_position() - start;
                    this.model_view_drag = Some(MovingPanel {
                        id: ghost.entity_id(),
                        start,
                        rect,
                        before: this.model_view_placement.clone(),
                    });
                    // The first motion can cross the entire distance before
                    // GPUI starts the drag. Apply it here as well as on moves.
                    this.model_view_placement.place(rect.moved(
                        [delta.x.into(), delta.y.into()],
                        resize,
                        viewport(window),
                    ));
                    this.layers.open(Layer::ModelViewDrag);
                    cx.notify();
                });
                ghost
            })
    }

    /// Measure the context meter without intercepting any pointer input.
    pub(super) fn model_view_anchor_measure(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let anchor = self.model_view_anchor.clone();
        let weak = cx.entity().downgrade();
        canvas(
            move |bounds, window, cx| {
                let rect = Some(Geometry {
                    x: bounds.origin.x.into(),
                    y: bounds.origin.y.into(),
                    w: bounds.size.width.into(),
                    h: bounds.size.height.into(),
                });
                if anchor.replace(rect) != rect {
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.layers.contains(Layer::ModelView)
                                && !this.model_view_placement.floating
                            {
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    pub(super) fn open_model_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.session.is_none() || self.state.project.is_none() {
            return;
        }
        self.layers.close(Layer::Palette);
        self.layers.open(Layer::ModelView);
        self.clear_model_view();
        self.refresh_model_view(window, cx);
    }

    /// Update the open panel without moving it above a compact/handoff dialog.
    pub(super) fn refresh_model_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.layers.contains(Layer::ModelView) {
            return;
        }
        let (Some(project), Some(session)) =
            (self.state.project.clone(), self.state.session.clone())
        else {
            return;
        };
        self.model_view_request.invalidate();
        let selection = self.state.selection();
        let ticket = self.model_view_request.ticket();
        let reply = self.backend.model_view(project, session.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ =
                this.update(cx, |this, cx| {
                    // Closed, or another conversation, while this was read.
                    if !this.model_view_request.accepts(
                        ticket,
                        this.state.current(&selection),
                        this.layers.contains(Layer::ModelView),
                    ) {
                        return;
                    }
                    match result {
                        Ok(found) => {
                            if this.model_view.as_ref().is_some_and(|old| {
                                old.epoch != found.epoch || old.rows != found.rows
                            }) {
                                this.model_view_open.clear();
                            }
                            this.model_view = Some(found);
                            this.model_view_error = None;
                        }
                        Err(error) => this.model_view_error = Some(error),
                    }
                    cx.notify();
                });
        })
        .detach();
        cx.notify();
    }

    /// Forgets what the dialog was showing, once its layer is gone.
    pub(super) fn clear_model_view(&mut self) {
        self.model_view_drag = None;
        self.model_view_press = None;
        self.layers.close(Layer::ModelViewDrag);
        self.model_view_request.invalidate();
        self.model_view = None;
        self.model_view_error = None;
        self.model_view_open.clear();
        self.model_view_kind = None;
    }

    /// Undoes the compaction the dialog shows; the dialog then shows the
    /// working set as it is again.
    fn undo_compaction(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(epoch) = self.model_view.as_ref().map(|view| view.epoch) {
            self.undo_compaction_at(epoch, window, cx);
        }
    }

    fn close_model_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layers.close(Layer::ModelView) {
            self.clear_model_view();
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    /// The latest request kind by kind, as the WebView's context usage
    /// lists it: each kind's tokens and share of the context window, and,
    /// opened, the tools it holds with what the model reads about each, or
    /// its text.
    fn render_sent(&self, sent: &SentContext, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut split = div().v_flex().gap_1().pb_3().child(
            div()
                .pb_1()
                .text_xs()
                .text_color(muted)
                .child(model_view::sent_line(sent)),
        );
        if sent.restored {
            split = split.child(div().text_xs().text_color(muted).child(tr(
                "Saved request counts, restored after restart. Tool and instruction details return after the next turn."
            )));
        }
        for (at, (kind, tokens, percent)) in model_view::sent_kinds(sent).into_iter().enumerate() {
            let opens = model_view::sent_opens(sent, kind);
            let open = opens && self.model_view_kind == Some(kind);
            let mut line = div()
                .id(("model-view-kind", at))
                .h_flex()
                .gap_2()
                .px_1()
                .rounded(cx.theme().radius)
                .text_xs()
                .child(
                    // As on the rows below, the arrow keeps its place.
                    div().w(px(14.)).flex_shrink_0().children(opens.then(|| {
                        glyph(if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .xsmall()
                        .text_color(muted)
                    })),
                )
                .child(div().w(px(150.)).flex_shrink_0().child(kind.label()))
                .child(share_bar(percent, cx))
                .child(
                    div()
                        .w(px(96.))
                        .flex_shrink_0()
                        .text_color(muted)
                        .child(format!("≈{} · {percent}%", compact(tokens as u64))),
                );
            if opens {
                line = line
                    .cursor_pointer()
                    .hover(|line| line.bg(cx.theme().accent))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model_view_kind = (this.model_view_kind != Some(kind)).then_some(kind);
                        cx.notify();
                    }));
            }
            split = split.child(line);
            if !open {
                continue;
            }
            let holds = div()
                .ml(px(24.))
                .mb_1()
                .p_2()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted)
                .text_xs();
            split = split.child(match model_view::holds(sent, kind) {
                Holds::Tools(tools) => {
                    let mut list = holds.v_flex().gap_0p5();
                    for tool in tools {
                        list = list.child(
                            div()
                                .h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(150.))
                                        .flex_shrink_0()
                                        .truncate()
                                        .child(tool.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(muted)
                                        .child(model_view::tool_line(tool).to_owned()),
                                ),
                        );
                    }
                    list
                }
                Holds::Text(text) => holds
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(model_view::opened_text(text)),
                Holds::Nothing => holds,
            });
        }
        split
    }

    pub(super) fn render_model_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let anchor = self
            .status
            .as_ref()
            .and_then(|status| status.usage.as_ref())
            .and_then(crate::controls::context_percent)
            .and_then(|_| self.model_view_anchor.get());
        let rect = self.model_view_placement.bounds(viewport(window), anchor);
        let floating = self.model_view_placement.floating;
        let header = div()
            .h_flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(
                self.model_view_drag_handle("model-view-move", rect, false, cx)
                    .flex_1()
                    .min_w_0()
                    .cursor_move()
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(tr(
                            "Drag to move; double-click to dock",
                        ))
                        .build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if event.click_count == 2 {
                                this.model_view_placement.dock();
                                cx.notify();
                            }
                        }),
                    )
                    .child(surfaces::title(tr("What the model is sent")).truncate()),
            )
            .child(
                Button::new("model-view-dock")
                    .small()
                    .label(tr(if floating {
                        "Dock panel"
                    } else {
                        "Float panel"
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if floating {
                            this.model_view_placement.dock();
                        } else {
                            this.model_view_placement.place(rect);
                        }
                        cx.notify();
                    })),
            )
            .child(
                icon_button("model-view-header-close", "close", "Close")
                    .on_click(cx.listener(|this, _, window, cx| this.close_model_view(window, cx))),
            );
        let grip = floating.then(|| {
            self.model_view_drag_handle("model-view-resize", rect, true, cx)
                .absolute()
                .right_0()
                .bottom_0()
                .size(px(18.))
                .cursor(CursorStyle::ResizeUpLeftDownRight)
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new(tr("Drag to resize")).build(window, cx)
                })
                .child(glyph("chevron-down").xsmall().text_color(muted))
                .into_any_element()
        });
        let mut card = surfaces::dialog(
            "model-view",
            DialogWidth::Wide,
            tr("What the model is sent"),
        )
        .gap_1()
        .floating(
            Bounds::new(point(px(rect.x), px(rect.y)), size(px(rect.w), px(rect.h))),
            header,
            grip,
        );
        if let Some(error) = &self.model_view_error {
            card = card.child(error_banner(error, cx));
        }
        match &self.model_view {
            None if self.model_view_error.is_none() => {
                card = card.child(div().text_sm().text_color(muted).child(tr("Reading…")));
            }
            None => {}
            Some(view) => {
                for line in [model_view::epoch_line(view), model_view::health_line(view)]
                    .into_iter()
                    .flatten()
                {
                    card = card.child(div().text_xs().text_color(muted).child(line));
                }
                if let Some(nudge) = model_view::nudge(view) {
                    card = card.child(
                        div()
                            .p_2()
                            .rounded(cx.theme().radius)
                            .bg(cx.theme().muted)
                            .text_sm()
                            .child(nudge),
                    );
                }
                card = card.child(
                    div()
                        .pb_2()
                        .text_xs()
                        .text_color(muted)
                        .child(model_view::summary(view)),
                );
                // What it is made of, as the WebView's context usage shows:
                // the latest request kind by kind, tools included, while
                // the host has it; the saved working set otherwise.
                if let Some(sent) = &view.sent {
                    card = card.child(self.render_sent(sent, cx));
                } else {
                    let kinds = model_view::by_kind(view);
                    if !kinds.is_empty() {
                        let mut split = div().v_flex().gap_1().pb_3();
                        for (name, tokens, percent) in kinds {
                            split = split.child(
                                div()
                                    .h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .child(div().w(px(150.)).flex_shrink_0().child(name))
                                    .child(share_bar(percent, cx))
                                    .child(
                                        div()
                                            .w(px(96.))
                                            .flex_shrink_0()
                                            .text_color(muted)
                                            .child(format!("≈{tokens} · {percent}%")),
                                    ),
                            );
                        }
                        card = card.child(split.child(div().text_xs().text_color(muted).child(tr(
                            "Tool definitions are made when a turn starts and are not counted here.",
                        ))));
                    }
                }
                for (index, row) in view.rows.iter().enumerate() {
                    let opens = model_view::opens(row);
                    let open = opens && self.model_view_open.contains(&index);
                    let mut line = div()
                        .id(("model-view-row", index))
                        .h_flex()
                        .items_start()
                        .gap_2()
                        .py_1()
                        .px_1()
                        .rounded(cx.theme().radius)
                        .child(
                            // The arrow keeps its place on rows that do not
                            // open, so the labels line up.
                            div()
                                .w(px(14.))
                                .pt_0p5()
                                .flex_shrink_0()
                                .children(opens.then(|| {
                                    glyph(if open {
                                        "chevron-down"
                                    } else {
                                        "chevron-right"
                                    })
                                    .xsmall()
                                    .text_color(muted)
                                })),
                        )
                        .child(
                            div()
                                .w(px(96.))
                                .flex_shrink_0()
                                .truncate()
                                .text_xs()
                                .pt_0p5()
                                .child(model_view::label(row)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(model_view::line(row)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .pt_0p5()
                                .text_color(muted)
                                .child(model_view::share(row, view)),
                        );
                    if opens {
                        line = line
                            .cursor_pointer()
                            .hover(|line| line.bg(cx.theme().accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.model_view_open.remove(&index) {
                                    this.model_view_open.insert(index);
                                }
                                cx.notify();
                            }));
                    }
                    card = card.child(line);
                    if open {
                        card = card.child(
                            div()
                                .ml(px(24.))
                                .mb_1()
                                .p_2()
                                .rounded(cx.theme().radius)
                                .bg(cx.theme().muted)
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(row.text.clone()),
                        );
                    }
                }
            }
        }
        let running = self.state.snapshot.as_ref().is_some_and(|s| s.running);
        let new_conversation = self
            .model_view
            .as_ref()
            .and_then(model_view::nudge)
            .map(|_| {
                Button::new("model-view-new-conversation")
                    .icon(glyph("plus"))
                    .label(tr("New conversation"))
                    .small()
                    .disabled(self.pending || self.compacting || self.state.project.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_model_view(window, cx);
                        this.create_session(window, cx);
                    }))
            });
        let undo = self
            .model_view
            .as_ref()
            .filter(|view| model_view::can_undo(view))
            .map(|_| {
                Button::new("model-view-undo")
                    .icon(glyph("undo-compact"))
                    .label(tr("Undo the compaction"))
                    .small()
                    .disabled(running || self.compacting || self.read_only().is_some())
                    .tooltip(tr(
                        "Send the model everything again, as before the compaction; only while nothing has been said since",
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.undo_compaction(window, cx)))
            });
        // Compacting is chosen in a dialog over this one.
        let compact = Button::new("model-view-compact")
            .icon(glyph("context-compact"))
            .label(tr("Compact…"))
            .small()
            .disabled(running || self.compacting || self.compact_refusal().is_some())
            .tooltip(self.compact_refusal().unwrap_or(tr("Compact context")))
            .on_click(cx.listener(|this, _, window, cx| this.open_compact(window, cx)));
        // So is handing the conversation off, as from the WebView's usage
        // panel; the dialog stays open under it.
        let handoff = Button::new("model-view-handoff")
            .icon(glyph("conversation-move"))
            .label(tr("Hand off…"))
            .small()
            .disabled(self.handoff_refusal().is_some() || self.compacting)
            .tooltip(tr(
                "Summarize the current context into a note you can edit, then start a new conversation from it",
            ))
            .on_click(cx.listener(|this, _, window, cx| this.open_handoff(window, cx)));
        let card = card
            .actions(undo)
            .action(compact)
            .actions(new_conversation)
            .action(handoff)
            .action(
                Button::new("model-view-close")
                    .label(tr("Close"))
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.close_model_view(window, cx))),
            );
        div()
            .id("model-view-placement")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_drag_move(
                cx.listener(|this, moved: &DragMoveEvent<PanelDrag>, window, cx| {
                    let Some(drag) = &this.model_view_drag else {
                        return;
                    };
                    let delta = moved.event.position - drag.start;
                    let next = drag.rect.moved(
                        [delta.x.into(), delta.y.into()],
                        moved.drag(cx).resize,
                        viewport(window),
                    );
                    this.model_view_placement.place(next);
                    cx.notify();
                }),
            )
            .child(card)
    }
}
