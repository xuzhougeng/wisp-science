use crate::{
    document_selection::Owner,
    i18n::{fill, tr},
    pdf_pages,
    pdf_text::{self, Mark, Selection},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use std::{cell::Cell, rc::Rc, sync::Arc};

struct Page {
    image: Arc<Image>,
    ratio: f32,
    text: Arc<pdf_text::Page>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}
pub(super) struct Reader {
    bytes: Arc<Vec<u8>>,
    first: usize,
    total: usize,
    pages: Vec<Page>,
    status: String,
    loading: bool,
    owner: Option<Owner>,
    on_selection: Option<Box<dyn Fn(&str, &mut Window, &mut App)>>,
    selection: Option<Selection>,
    dragging: bool,
    focus: FocusHandle,
}

impl Reader {
    pub(super) fn open(bytes: Vec<u8>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut reader = Self {
                bytes: Arc::new(bytes),
                first: 0,
                total: 0,
                pages: Vec::new(),
                status: String::new(),
                loading: false,
                owner: None,
                on_selection: None,
                selection: None,
                dragging: false,
                focus: cx.focus_handle(),
            };
            reader.load(0, cx);
            reader
        })
    }

    pub(super) fn on_selection(
        &mut self,
        owner: Owner,
        callback: Box<dyn Fn(&str, &mut Window, &mut App)>,
    ) {
        if self.owner.as_ref() != Some(&owner) {
            self.selection = None;
            self.dragging = false;
        }
        self.owner = Some(owner);
        self.on_selection = Some(callback);
    }

    fn publish(&self, window: &mut Window, cx: &mut App) {
        if let Some(callback) = &self.on_selection {
            callback(&self.selected_text(true), window, cx);
        }
    }

    fn selected_text(&self, evidence: bool) -> String {
        let Some(selection) = self.selection else {
            return String::new();
        };
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(index, page)| {
                let text = page
                    .text
                    .text(selection.range(index, page.text.letters.len()));
                if text.is_empty() {
                    None
                } else if evidence {
                    Some(format!(
                        "{}:\n{text}",
                        fill(tr("Page {}"), &[&(self.first + index + 1)])
                    ))
                } else {
                    Some(text)
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn copy(&self, cx: &mut App) {
        let text = self.selected_text(false);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn hit(&self, position: Point<Pixels>, nearest: bool) -> Option<Mark> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(index, page)| {
                let bounds = page.bounds.get()?;
                if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                    return None;
                }
                let x = f64::from(
                    f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width),
                );
                let y = f64::from(
                    f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height),
                );
                let letter = page.text.hit(x, y, nearest)?;
                let [left, top, right, bottom] = page.text.letters[letter].bounds;
                let dx =
                    (left - x).max(0.).max(x - right) * f64::from(f32::from(bounds.size.width));
                let dy =
                    (top - y).max(0.).max(y - bottom) * f64::from(f32::from(bounds.size.height));
                Some((
                    Mark {
                        page: index,
                        letter,
                    },
                    dx * dx + dy * dy,
                ))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(mark, _)| mark)
    }

    fn down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        let mark = self.hit(event.position, false);
        self.selection = mark.map(|head| Selection {
            anchor: if event.modifiers.shift {
                self.selection.map_or(head, |s| s.anchor)
            } else {
                head
            },
            head,
        });
        self.dragging = mark.is_some();
        self.publish(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn move_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if let Some(head) = self.hit(position, true) {
            if let Some(selection) = &mut self.selection {
                if selection.head != head {
                    selection.head = head;
                    cx.notify();
                }
            }
        }
    }

    fn finish(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.move_to(event.position, cx);
            self.dragging = false;
            self.publish(window, cx);
            cx.notify();
        }
    }

    fn load(&mut self, first: usize, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.selection = None;
        self.dragging = false;
        self.status = tr("Drawing the pages…").into();
        self.pages.clear();
        let bytes = self.bytes.clone();
        let task = cx.background_spawn(async move {
            pdf_pages::draw(bytes, first, pdf_pages::SHOWN, pdf_pages::SCALE)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |reader, cx| {
                reader.loading = false;
                match result {
                    Ok(drawn) => {
                        reader.status = pdf_pages::note(&drawn);
                        reader.first = drawn.first;
                        reader.total = drawn.total;
                        reader.pages = drawn
                            .pages
                            .into_iter()
                            .zip(drawn.text)
                            .map(|(png, text)| {
                                let ratio = pdf_pages::png_size(&png)
                                    .map_or(1.414, |(w, h)| h as f32 / w.max(1) as f32);
                                Page {
                                    image: Arc::new(Image::from_bytes(ImageFormat::Png, png)),
                                    ratio,
                                    text: Arc::new(text),
                                    bounds: Rc::new(Cell::new(None)),
                                }
                            })
                            .collect();
                    }
                    Err(error) => reader.status = error,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Reader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let selected = cx.theme().primary.opacity(0.3);
        let pager = div()
            .h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .child(div().flex_1().text_xs().child(self.status.clone()))
            .child(
                Button::new("copy-pdf-selection")
                    .label(tr("Copy selected text"))
                    .xsmall()
                    .ghost()
                    .disabled(self.selection.is_none() || self.loading)
                    .on_click(cx.listener(|reader, _, _, cx| reader.copy(cx))),
            )
            .when(self.total > pdf_pages::SHOWN, |bar| {
                bar.child(
                    Button::new("previous-pdf-pages")
                        .label(tr("Previous pages"))
                        .xsmall()
                        .ghost()
                        .disabled(self.loading || self.first == 0)
                        .on_click(cx.listener(|reader, _, window, cx| {
                            reader.load(reader.first.saturating_sub(pdf_pages::SHOWN), cx);
                            reader.publish(window, cx);
                        })),
                )
                .child(
                    Button::new("next-pdf-pages")
                        .label(tr("Next pages"))
                        .xsmall()
                        .ghost()
                        .disabled(self.loading || self.first + pdf_pages::SHOWN >= self.total)
                        .on_click(cx.listener(|reader, _, window, cx| {
                            reader.load(reader.first + pdf_pages::SHOWN, cx);
                            reader.publish(window, cx);
                        })),
                )
            });
        let list = div().id(("pdf-pages", self.first)).flex_1().min_h_0().v_flex().gap_3().p_3()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|reader, event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                let command = if cfg!(target_os="macos") { stroke.modifiers.platform }
                    else { stroke.modifiers.control };
                if command && stroke.key == "c" { reader.copy(cx); cx.stop_propagation(); }
                else if command && stroke.key == "a" {
                    let first = reader.pages.iter().position(|p| !p.text.letters.is_empty());
                    let last = reader.pages.iter().rposition(|p| !p.text.letters.is_empty());
                    reader.selection = first.zip(last).map(|(first, last)| Selection {
                        anchor: Mark { page: first, letter: 0 },
                        head: Mark { page: last, letter: reader.pages[last].text.letters.len() - 1 },
                    });
                    reader.publish(window, cx); cx.stop_propagation(); cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|reader, event, window, cx| reader.down(event, window, cx)))
            .on_mouse_move(cx.listener(|reader, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) { reader.move_to(event.position, cx); }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|reader, event, window, cx| reader.finish(event, window, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|reader, event, window, cx| reader.finish(event, window, cx)))
            .overflow_y_scroll()
            .children(self.pages.iter().enumerate().map(|(index, page)| {
                let geometry = page.bounds.clone();
                let text = page.text.clone();
                let range = self.selection.map_or(0..0, |s| s.range(index, text.letters.len()));
                let overlay = canvas(move |bounds, _, _| geometry.set(Some(bounds)),
                    move |bounds, _, window, _| {
                        for letter in &text.letters[range.clone()] {
                            let [left, top, right, bottom] = letter.bounds.map(|v| v as f32);
                            window.paint_quad(gpui::fill(Bounds::new(
                                point(bounds.origin.x + bounds.size.width * left, bounds.origin.y + bounds.size.height * top),
                                size(bounds.size.width * (right-left), bounds.size.height * (bottom-top))), selected));
                        }
                    }).absolute().top_0().left_0().size_full();
                div().v_flex().items_center().gap_1()
                    .child(div().w_full().relative().pb(relative(page.ratio))
                        .cursor_text()
                        .child(img(page.image.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Contain))
                        .child(overlay))
                    .child(div().text_xs().text_color(muted).child(fill(tr("Page {}"), &[&(self.first+index+1)])))
                    .when(page.text.letters.is_empty(), |page| page.child(div().text_xs().text_color(muted)
                        .child(tr("No selectable text on this page. OCR is not available."))))
                    .when(page.text.incomplete, |page| page.child(div().text_xs().text_color(muted)
                        .child(tr("Some PDF text is unavailable or exceeds the preview limit; selections may be incomplete."))))
            }));
        div().v_flex().flex_1().min_h_0().child(pager)
            .child(div().px_3().text_xs().text_color(muted)
                .child(tr("Drag across text to select; Shift-click extends, Ctrl/Cmd+A selects the loaded pages.")))
            .child(list)
    }
}
