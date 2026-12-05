//! Native selectable residue grid, shared by project and SSH previews.
use crate::{
    document_selection::Owner,
    i18n::{fill, tr},
    sequences::{self, Alignment, Cell, Residue, Selection},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use std::sync::Arc;

const PAGE: usize = 100;
const CELL: f32 = 14.;
const NAME: f32 = 140.;

pub(super) struct Reader {
    read: Arc<Alignment>,
    page: usize,
    owner: Option<Owner>,
    callback: Option<Box<dyn Fn(&str, &mut Window, &mut App)>>,
    selection: Option<Selection>,
    copied: String,
    dragging: bool,
    focus: FocusHandle,
    rows: UniformListScrollHandle,
    horizontal: ScrollHandle,
}
impl Reader {
    pub(super) fn new(read: Alignment, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            read: Arc::new(read),
            page: 0,
            owner: None,
            callback: None,
            selection: None,
            copied: String::new(),
            dragging: false,
            focus: cx.focus_handle(),
            rows: UniformListScrollHandle::new(),
            horizontal: ScrollHandle::new(),
        })
    }
    pub(super) fn on_selection(
        &mut self,
        owner: Owner,
        callback: Box<dyn Fn(&str, &mut Window, &mut App)>,
    ) {
        if self.owner.as_ref() != Some(&owner) {
            self.selection = None;
            self.copied.clear();
            self.dragging = false;
        }
        self.owner = Some(owner);
        self.callback = Some(callback);
    }
    fn width(&self) -> usize {
        self.read.rows.iter().map(String::len).max().unwrap_or(0)
    }
    fn clear_evidence(&mut self, window: &mut Window, cx: &mut App) {
        self.copied.clear();
        if let Some(callback) = &self.callback {
            callback("", window, cx);
        }
    }
    fn publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copied = self
            .selection
            .map_or_else(String::new, |s| s.fasta(&self.read));
        if let Some(callback) = &self.callback {
            callback(
                &self
                    .selection
                    .map_or_else(String::new, |s| s.evidence(&self.read)),
                window,
                cx,
            );
        }
        cx.notify();
    }
    fn choose(&mut self, cell: Cell, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(head) = Selection::clamped(cell, &self.read) else {
            return;
        };
        self.selection = Some(Selection {
            anchor: if extend {
                self.selection.map_or(head, |s| s.anchor)
            } else {
                head
            },
            head,
        });
        self.clear_evidence(window, cx);
        self.dragging = true;
        self.focus.focus(window);
        cx.stop_propagation();
        cx.notify();
    }
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            self.publish(window, cx);
        }
    }
    fn copy(&self, cx: &mut App) {
        if !self.copied.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.copied.clone()));
        }
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let command = if cfg!(target_os = "macos") {
            stroke.modifiers.platform
        } else {
            stroke.modifiers.control
        };
        if command && stroke.key == "c" {
            self.copy(cx);
            cx.stop_propagation();
            return;
        }
        if command && stroke.key == "a" {
            self.selection = Selection::all(&self.read);
        } else {
            if command || stroke.modifiers.alt {
                return;
            }
            let Cell { row, column } = self
                .selection
                .map_or(Cell { row: 0, column: 0 }, |s| s.head);
            let next = match stroke.key.as_str() {
                "left" => Cell {
                    row,
                    column: column.saturating_sub(1),
                },
                "right" => Cell {
                    row,
                    column: column.saturating_add(1),
                },
                "up" => Cell {
                    row: row.saturating_sub(1),
                    column,
                },
                "down" => Cell {
                    row: row.saturating_add(1),
                    column,
                },
                _ => return,
            };
            let Some(head) = Selection::clamped(next, &self.read) else {
                return;
            };
            self.selection = Some(Selection {
                anchor: if stroke.modifiers.shift {
                    self.selection.map_or(head, |s| s.anchor)
                } else {
                    head
                },
                head,
            });
            self.page = head.column / PAGE;
            self.rows.scroll_to_item(head.row, ScrollStrategy::Top);
            let mut offset = self.horizontal.offset();
            let x = NAME + (head.column % PAGE) as f32 * CELL;
            let left = -f32::from(offset.x);
            let width = f32::from(self.horizontal.bounds().size.width);
            if x < left {
                offset.x = px(-x);
            } else if x + CELL > left + width {
                offset.x = px(-(x + CELL - width).max(0.));
            }
            self.horizontal.set_offset(offset);
        }
        self.dragging = false;
        self.publish(window, cx);
        cx.stop_propagation();
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let from = self.page * PAGE;
        let to = (from + PAGE).min(self.width());
        let sequence = &self.read.rows[index];
        let selected_color = cx.theme().primary.opacity(0.4);
        let mut row = div()
            .id(("sequence-row", index))
            .h_flex()
            .h(px(22.))
            .w(px(NAME + (to - from) as f32 * CELL))
            .child(
                div()
                    .id(("sequence-name", index))
                    .w(px(NAME))
                    .flex_shrink_0()
                    .px_2()
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .cursor_pointer()
                    .child(self.read.names[index].clone())
                    .on_click(cx.listener(move |reader, _, window, cx| {
                        if let Some(all) = Selection::all(&reader.read) {
                            reader.selection = Some(Selection {
                                anchor: Cell {
                                    row: index,
                                    column: 0,
                                },
                                head: Cell {
                                    row: index,
                                    column: all.head.column,
                                },
                            });
                            reader.dragging = false;
                            reader.focus.focus(window);
                            reader.publish(window, cx);
                        }
                    })),
            );
        for column in from..to {
            let cell = Cell { row: index, column };
            let letter = sequence.as_bytes().get(column).copied().map(char::from);
            let background = if self.selection.is_some_and(|s| s.contains(cell)) {
                Some(selected_color)
            } else {
                letter.and_then(|ch| colour(sequences::classify(ch, self.read.nucleic)))
            };
            row = row.child(
                div()
                    .id(("residue", column))
                    .w(px(CELL))
                    .h_full()
                    .flex_shrink_0()
                    .text_center()
                    .cursor_text()
                    .when_some(background, |cell, bg| cell.bg(bg))
                    .child(letter.map_or_else(String::new, |ch| ch.to_string()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |reader, event: &MouseDownEvent, window, cx| {
                            reader.choose(cell, event.modifiers.shift, window, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(move |reader, event: &MouseMoveEvent, _, cx| {
                        if reader.dragging && event.pressed_button == Some(MouseButton::Left) {
                            if let Some(selection) = &mut reader.selection {
                                if selection.head != cell {
                                    selection.head = cell;
                                    cx.notify();
                                }
                            }
                        }
                    })),
            );
        }
        row.into_any_element()
    }
}

fn colour(kind: Residue) -> Option<Hsla> {
    let hue = match kind {
        Residue::Hydrophobic | Residue::Cytosine => 0.6,
        Residue::Aromatic => 0.5,
        Residue::Positive | Residue::Thymine => 0.,
        Residue::Negative => 0.83,
        Residue::Polar | Residue::Adenine => 0.33,
        Residue::Glycine | Residue::Guanine => 0.08,
        Residue::Proline => 0.15,
        Residue::Cysteine => 0.92,
        Residue::Gap | Residue::Other => return None,
    };
    Some(hsla(hue, 0.65, 0.55, 0.35))
}
impl Render for Reader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.width();
        let pages = width.div_ceil(PAGE).max(1);
        let from = self.page * PAGE;
        let to = (from + PAGE).min(width);
        let muted = cx.theme().muted_foreground;
        let mut bar = div()
            .h_flex()
            .gap_2()
            .px_3()
            .py_1()
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(muted)
                    .child(sequences::note(&self.read)),
            )
            .child(
                Button::new("sequence-copy")
                    .label(tr("Copy selected FASTA"))
                    .xsmall()
                    .ghost()
                    .disabled(self.copied.is_empty() || self.dragging)
                    .on_click(cx.listener(|reader, _, _, cx| reader.copy(cx))),
            );
        if pages > 1 {
            bar = bar
                .child(
                    Button::new("sequence-back")
                        .label(tr("Earlier columns"))
                        .xsmall()
                        .ghost()
                        .disabled(self.page == 0)
                        .on_click(cx.listener(|reader, _, _, cx| {
                            reader.page = reader.page.saturating_sub(1);
                            reader.horizontal.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(fill(tr("Columns {}–{}"), &[&(from + 1), &to])),
                )
                .child(
                    Button::new("sequence-next")
                        .label(tr("Later columns"))
                        .xsmall()
                        .ghost()
                        .disabled(self.page + 1 >= pages)
                        .on_click(cx.listener(move |reader, _, _, cx| {
                            reader.page = (reader.page + 1).min(pages - 1);
                            reader.horizontal.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        })),
                );
        }
        let list = uniform_list(
            "sequence-rows",
            self.read.rows.len(),
            cx.processor(|reader, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| reader.row(index, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.rows.clone())
        .flex_1()
        .min_h_0()
        .w(px(NAME + (to - from) as f32 * CELL));
        div().v_flex().flex_1().min_h_0().child(bar)
            .child(div().px_3().text_xs().text_color(muted).child(tr("Drag or Shift-click to select residues; Shift+arrows extends, Ctrl/Cmd+A selects the preview.")))
            .when_some(self.selection, |root, selected| root.child(div().px_3().text_xs().text_color(muted)
                .child(fill(tr("Alignment columns {}–{}"), &[&(selected.columns().start+1), &selected.columns().end]))))
            .child(div().id("sequence-grid").v_flex().flex_1().min_h_0().overflow_x_scroll().track_scroll(&self.horizontal)
                .track_focus(&self.focus).font_family(cx.theme().mono_font_family.clone()).text_xs()
                .on_key_down(cx.listener(|reader, event, window, cx| reader.key(event, window, cx)))
                .on_mouse_up(MouseButton::Left, cx.listener(|reader, _, window, cx| reader.finish(window, cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|reader, _, window, cx| reader.finish(window, cx)))
                .child(list))
    }
}
