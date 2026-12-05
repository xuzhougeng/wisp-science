//! Raster pictures and native SVGs share preview geometry. SVG parsing and
//! redraws run off the UI thread; only one render runs per open picture.
use gpui::{
    App, AppContext, Context, Entity, Image, ImageFormat, ImageSource, RenderImage, Window,
};
use std::sync::Arc;
use wisp_app::svg;

#[derive(Clone)]
pub enum Picture {
    Raster(Arc<Image>),
    Vector(Entity<Vector>),
}

impl Picture {
    pub fn open<T: 'static>(format: ImageFormat, bytes: Vec<u8>, cx: &mut Context<T>) -> Self {
        if format != ImageFormat::Svg {
            return Self::Raster(Arc::new(Image::from_bytes(format, bytes)));
        }
        let vector = cx.new(|cx| {
            cx.on_release(|vector: &mut Vector, cx| {
                if let Some(image) = vector.image.take() {
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
            })
            .detach();
            let task =
                cx.background_spawn(async move { svg::Document::parse(&bytes).map(Arc::new) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this: &mut Vector, cx| {
                    match result {
                        Ok(document) => this.document = Some(document),
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                });
            })
            .detach();
            Vector::default()
        });
        cx.observe(&vector, |_, _, cx| cx.notify()).detach();
        Self::Vector(vector)
    }

    pub fn natural<T: 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> Option<(f32, f32)> {
        match self {
            Self::Raster(image) => image.clone().use_render_image(window, cx).map(|data| {
                let size = data.size(0);
                (size.width.0 as f32, size.height.0 as f32)
            }),
            Self::Vector(vector) => vector.read(cx).document.as_ref().map(|doc| doc.size()),
        }
    }

    pub fn current(&self, cx: &App) -> Option<ImageSource> {
        match self {
            Self::Raster(image) => Some(ImageSource::Image(image.clone())),
            Self::Vector(vector) => vector.read(cx).image.clone().map(ImageSource::Render),
        }
    }

    pub fn error(&self, cx: &App) -> Option<String> {
        match self {
            Self::Raster(_) => None,
            Self::Vector(vector) => vector.read(cx).error.clone(),
        }
    }

    pub fn at(&self, width: f32, height: f32, cx: &mut App) -> Option<ImageSource> {
        if let (Self::Vector(vector), Some(size)) = (self, svg::preview_size(width, height)) {
            vector.update(cx, |vector, cx| {
                vector.queue.wanted = Some(size);
                vector.start(cx);
            });
        }
        self.current(cx)
    }
}

type Size = (u32, u32);

/// Coalesce wheel/window/DPI changes; a late image never replaces the current
/// request, and an unsuccessful size does not retry on every paint.
#[derive(Default)]
struct DrawQueue {
    wanted: Option<Size>,
    running: Option<Size>,
    settled: Option<Size>,
}
impl DrawQueue {
    fn begin(&mut self) -> Option<Size> {
        if self.running.is_some() || self.wanted == self.settled {
            return None;
        }
        self.running = self.wanted;
        self.running
    }
    fn finish(&mut self, size: Size) -> bool {
        if self.running != Some(size) {
            return false;
        }
        self.running = None;
        let current = self.wanted == Some(size);
        if current {
            self.settled = Some(size);
        }
        current
    }
}

#[derive(Default)]
pub struct Vector {
    document: Option<Arc<svg::Document>>,
    image: Option<Arc<RenderImage>>,
    error: Option<String>,
    queue: DrawQueue,
}
impl Vector {
    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let Some(size) = self.queue.begin() else {
            return;
        };
        let renderer = cx.svg_renderer();
        let task = cx.background_spawn(async move {
            let png = document.render(size.0, size.1)?;
            Image::from_bytes(ImageFormat::Png, png).to_image_data(renderer)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |vector, cx| {
                if vector.queue.finish(size) {
                    match result {
                        Ok(image) => {
                            if let Some(old) = vector.image.replace(image) {
                                cx.defer(move |cx| cx.drop_image(old, None));
                            }
                            vector.error = None;
                        }
                        Err(error) => vector.error = Some(error.to_string()),
                    }
                }
                vector.start(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn svg_redraw_coalesces_zoom_and_ignores_stale_results() {
        let mut queue = DrawQueue::default();
        queue.wanted = Some((100, 60));
        assert_eq!(queue.begin(), Some((100, 60)));
        for size in [(200, 120), (300, 180), (400, 240)] {
            queue.wanted = Some(size);
            assert_eq!(queue.begin(), None);
        }
        assert!(!queue.finish((100, 60)));
        assert_eq!(queue.begin(), Some((400, 240)));
        assert!(!queue.finish((100, 60))); // Cannot release the new render.
        assert_eq!(queue.begin(), None);
        assert!(queue.finish((400, 240)));
        assert_eq!(queue.begin(), None); // Also prevents loops after an error.
        queue.wanted = Some((200, 120));
        assert_eq!(queue.begin(), Some((200, 120)));
        queue.wanted = Some((400, 240));
        assert!(!queue.finish((200, 120)));
        assert_eq!(queue.begin(), None); // The last accepted image already fits.
    }
}
