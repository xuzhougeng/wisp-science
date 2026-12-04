use crate::{
    i18n::{fill, tr},
    pdf_pages,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use std::sync::Arc;

pub(super) struct Reader {
    bytes: Arc<Vec<u8>>,
    first: usize,
    total: usize,
    images: Vec<(Arc<Image>, f32)>,
    status: String,
    loading: bool,
}

impl Reader {
    pub(super) fn open(bytes: Vec<u8>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut reader = Self {
                bytes: Arc::new(bytes),
                first: 0,
                total: 0,
                images: Vec::new(),
                status: String::new(),
                loading: false,
            };
            reader.load(0, cx);
            reader
        })
    }

    fn load(&mut self, first: usize, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.status = tr("Drawing the pages…").into();
        self.images.clear();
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
                        reader.images = drawn
                            .pages
                            .into_iter()
                            .map(|png| {
                                let ratio = pdf_pages::png_size(&png)
                                    .map_or(1.414, |(w, h)| h as f32 / w.max(1) as f32);
                                (Arc::new(Image::from_bytes(ImageFormat::Png, png)), ratio)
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
        let pager = div()
            .h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .child(div().flex_1().text_xs().child(self.status.clone()))
            .when(self.total > pdf_pages::SHOWN, |bar| {
                bar.child(
                    Button::new("previous-pdf-pages")
                        .label(tr("Previous pages"))
                        .xsmall()
                        .ghost()
                        .disabled(self.loading || self.first == 0)
                        .on_click(cx.listener(|reader, _, _, cx| {
                            reader.load(reader.first.saturating_sub(pdf_pages::SHOWN), cx)
                        })),
                )
                .child(
                    Button::new("next-pdf-pages")
                        .label(tr("Next pages"))
                        .xsmall()
                        .ghost()
                        .disabled(self.loading || self.first + pdf_pages::SHOWN >= self.total)
                        .on_click(cx.listener(|reader, _, _, cx| {
                            reader.load(reader.first + pdf_pages::SHOWN, cx)
                        })),
                )
            });
        let list = div()
            .id(("pdf-pages", self.first))
            .flex_1()
            .min_h_0()
            .v_flex()
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .children(
                self.images
                    .iter()
                    .enumerate()
                    .map(|(index, (image, ratio))| {
                        div()
                            .v_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w_full()
                                    .relative()
                                    .pb(relative(*ratio))
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        img(image.clone())
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .size_full()
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(fill(tr("Page {}"), &[&(self.first + index + 1)])),
                            )
                    }),
            );
        div().v_flex().flex_1().min_h_0().child(pager).child(list)
    }
}
