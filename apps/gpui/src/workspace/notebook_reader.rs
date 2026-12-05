//! One immutable rich document per preview. Workers hold only a weak entity, so
//! closing/reopening a path cannot install the old figures in the new reader.
use super::surfaces;
use crate::i18n::{fill, tr};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    text::TextView,
};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use wisp_dto::notebook_preview::{
    ATTACHMENT_URI_PREFIX, AnimatedAttachment, Animation, Attachment, DocumentFormat as Format,
    DocumentSource, Part,
};

enum Shown {
    Markdown(String),
    Html { text: String, plain: Option<String> },
    Image(Arc<Image>, f32),
    Animated(SharedUri, f32),
    Notice(String),
}

pub(super) struct Reader {
    parts: Vec<Shown>,
    status: Option<String>,
    images: Entity<InlineImages>,
    plain_outputs: HashSet<usize>,
    selection: crate::document_selection::Parts,
    selection_callback: Option<Rc<dyn Fn(&str, &mut Window, &mut App)>>,
    _lifetime: PreviewLifetime,
}

/// A preview-local resolver. Unknown URLs and filesystem resources are refused
/// before GPUI's resource loader can fetch them.
enum NativeImage {
    Still(Arc<Image>),
    Animated {
        frames: Vec<Arc<Image>>,
        delays: Vec<u32>,
        total_plays: Option<u32>,
        started: Option<Instant>,
    },
}

impl NativeImage {
    fn animation(image: Animation) -> Self {
        let delays = image
            .frames
            .iter()
            .map(|frame| frame.delay_millis)
            .collect();
        Self::Animated {
            frames: image
                .frames
                .into_iter()
                .map(|frame| Arc::new(Image::from_bytes(ImageFormat::Png, frame.png)))
                .collect(),
            delays,
            total_plays: image.total_plays,
            started: None,
        }
    }

    fn frames(&self) -> &[Arc<Image>] {
        match self {
            Self::Still(image) => std::slice::from_ref(image),
            Self::Animated { frames, .. } => frames,
        }
    }

    fn frame(&mut self, now: Instant) -> (usize, Arc<Image>, bool) {
        match self {
            Self::Still(image) => (0, image.clone(), false),
            Self::Animated {
                frames,
                delays,
                total_plays,
                started,
            } => {
                let start = *started.get_or_insert(now);
                let elapsed = now
                    .saturating_duration_since(start)
                    .as_millis()
                    .min(u64::MAX as u128) as u64;
                let (index, playing) =
                    wisp_app::notebook::animation_frame_at(delays, *total_plays, elapsed);
                (index, frames[index].clone(), playing)
            }
        }
    }
}

struct InlineImages {
    sources: HashMap<String, NativeImage>,
    rendered: HashMap<(String, usize), Arc<RenderImage>>,
}

fn attachment_key(resource: &Resource) -> Option<&str> {
    match resource {
        Resource::Uri(uri) if uri.starts_with(ATTACHMENT_URI_PREFIX) => Some(uri.as_ref()),
        _ => None,
    }
}

impl InlineImages {
    fn insert_embedded(&mut self, images: Vec<Attachment>, animations: Vec<AnimatedAttachment>) {
        for image in images {
            self.sources.insert(
                image.uri,
                NativeImage::Still(Arc::new(Image::from_bytes(ImageFormat::Png, image.png))),
            );
        }
        for animation in animations {
            self.sources
                .insert(animation.uri, NativeImage::animation(animation.image));
        }
    }

    fn source_key<'a>(&self, resource: &'a Resource) -> Option<&'a str> {
        let key = attachment_key(resource)?;
        self.sources.contains_key(key).then_some(key)
    }

    fn new(cx: &mut App) -> Entity<Self> {
        let images = cx.new(|_| Self {
            sources: HashMap::new(),
            rendered: HashMap::new(),
        });
        cx.observe_release(&images, |images, cx| {
            for source in images.sources.values() {
                for frame in source.frames() {
                    ImageSource::Image(frame.clone()).remove_asset(cx);
                }
            }
            for image in images.rendered.values() {
                cx.drop_image(image.clone(), None);
            }
        })
        .detach();
        images
    }
}

impl ImageCache for InlineImages {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let Some(key) = self.source_key(resource) else {
            return Some(Err(ImageCacheError::Asset(
                "Notebook image is not an embedded attachment".into(),
            )));
        };
        // Warm all bounded frames before starting the clock. A slow initial
        // decode must not consume a finite animation before it can be seen.
        if let NativeImage::Animated {
            frames,
            started: None,
            ..
        } = &self.sources[key]
        {
            let mut ready = true;
            for (index, source) in frames.iter().enumerate() {
                let frame_key = (key.to_owned(), index);
                if !self.rendered.contains_key(&frame_key) {
                    if let Some(image) = source.clone().use_render_image(window, cx) {
                        self.rendered.insert(frame_key, image);
                    } else {
                        ready = false;
                    }
                }
            }
            if !ready {
                return self.rendered.get(&(key.to_owned(), 0)).cloned().map(Ok);
            }
        }
        let (index, source, playing) = self.sources.get_mut(key).unwrap().frame(Instant::now());
        if playing {
            window.request_animation_frame();
        }
        let frame_key = (key.to_owned(), index);
        if let Some(image) = self.rendered.get(&frame_key) {
            return Some(Ok(image.clone()));
        }
        let image = source.use_render_image(window, cx)?;
        self.rendered.insert(frame_key, image.clone());
        Some(Ok(image))
    }
}

impl Reader {
    pub(super) fn on_selection(
        &mut self,
        owner: crate::document_selection::Owner,
        callback: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) {
        self.selection.bind(owner);
        self.selection_callback = Some(Rc::new(callback));
    }

    fn select_part(
        &mut self,
        epoch: u64,
        index: usize,
        plain: bool,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selection.select(
            epoch,
            crate::document_selection::Part { index, plain },
            text,
        ) {
            if let Some(callback) = &self.selection_callback {
                callback(self.selection.text(), window, cx);
            }
        }
    }

    pub(super) fn from_parts(result: Result<Vec<Part>, String>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut reader = Self {
                parts: Vec::new(),
                status: None,
                images: InlineImages::new(cx),
                plain_outputs: HashSet::new(),
                selection: Default::default(),
                selection_callback: None,
                _lifetime: PreviewLifetime(Arc::new(AtomicBool::new(false))),
            };
            match result {
                Ok(parts) => reader.install(parts, cx),
                Err(error) => {
                    reader.status = Some(fill(
                        tr("Cannot preview this document: {}"),
                        &[&crate::i18n::host(&error)],
                    ))
                }
            }
            reader
        })
    }

    fn install(&mut self, parts: Vec<Part>, cx: &mut App) {
        self.status = None;
        self.parts = parts
            .into_iter()
            .enumerate()
            .map(|(index, part)| match part {
                Part::Markdown { text } => Shown::Markdown(text),
                Part::MarkdownImages {
                    text,
                    images,
                    animations,
                } => {
                    self.images.update(cx, |cache, _| {
                        cache.insert_embedded(images, animations);
                    });
                    Shown::Markdown(text)
                }
                Part::Animation { image } => {
                    let ratio = image.height as f32 / image.width.max(1) as f32;
                    let uri = format!("{ATTACHMENT_URI_PREFIX}output-{index}");
                    self.images.update(cx, |cache, _| {
                        cache
                            .sources
                            .insert(uri.clone(), NativeImage::animation(image));
                    });
                    Shown::Animated(uri.into(), ratio)
                }
                Part::Html {
                    text,
                    plain,
                    images,
                    animations,
                } => {
                    self.images
                        .update(cx, |cache, _| cache.insert_embedded(images, animations));
                    Shown::Html { text, plain }
                }
                Part::Notice { text } => Shown::Notice(text),
                Part::Image { png, width, height } => Shown::Image(
                    Arc::new(Image::from_bytes(ImageFormat::Png, png)),
                    height as f32 / width.max(1) as f32,
                ),
            })
            .collect();
    }

    pub(super) fn open(
        source: DocumentSource,
        text: String,
        truncated: bool,
        backend: &crate::backend::Backend,
        cx: &mut App,
    ) -> Entity<Self> {
        Self::open_as(source, text, truncated, Format::Notebook, backend, cx)
    }

    pub(super) fn open_html(
        source: DocumentSource,
        text: String,
        truncated: bool,
        backend: &crate::backend::Backend,
        cx: &mut App,
    ) -> Entity<Self> {
        Self::open_as(source, text, truncated, Format::Html, backend, cx)
    }

    fn open_as(
        source: DocumentSource,
        text: String,
        truncated: bool,
        format: Format,
        backend: &crate::backend::Backend,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let lifetime = PreviewLifetime(Arc::new(AtomicBool::new(false)));
            let task =
                backend.rich_document_preview(source, format, text, truncated, lifetime.0.clone());
            cx.spawn(async move |this, cx| {
                let result = crate::backend::receive(task).await;
                let _ = this.update(cx, |reader: &mut Self, cx| {
                    match result {
                        Ok(parts) => {
                            reader.install(parts, cx);
                        }
                        Err(error) => {
                            reader.status = Some(fill(
                                match format {
                                    Format::Notebook => tr("Cannot preview this notebook: {}"),
                                    Format::Html => tr("Cannot preview this HTML page: {}"),
                                },
                                &[&crate::i18n::host(&error.to_string())],
                            ))
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            Self {
                parts: Vec::new(),
                _lifetime: lifetime,
                images: InlineImages::new(cx),
                plain_outputs: HashSet::new(),
                selection: Default::default(),
                selection_callback: None,
                status: Some(tr("Loading preview…").into()),
            }
        })
    }
}

/// Its token travels to the worker; only the preview owns this guard.
struct PreviewLifetime(Arc<AtomicBool>);
impl Drop for PreviewLifetime {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .image_cache(self.images.clone())
            .id("notebook-parts")
            .v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .p_3()
            .overflow_y_scroll();
        if let Some(status) = &self.status {
            list = list.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(status.clone()),
            );
        }
        let epoch = self.selection.epoch();
        for (index, part) in self.parts.iter().enumerate() {
            list = list.child(match part {
                Shown::Markdown(text) => div().flex_shrink_0().child(
                    surfaces::markdown(
                        SharedString::from(format!("notebook-part-{index}")),
                        text.clone(),
                        window,
                        cx,
                    )
                    .selectable(true)
                    .on_selection(cx.listener(
                        move |reader, text: &str, window, cx| {
                            reader.select_part(epoch, index, false, text, window, cx)
                        },
                    )),
                ),
                Shown::Html { text, plain } => {
                    let show_plain = self.plain_outputs.contains(&index) && plain.is_some();
                    let mut block = div().v_flex().flex_shrink_0().gap_1();
                    if plain.is_some() {
                        block = block.child(
                            Button::new(("notebook-html-toggle", index))
                                .label(if show_plain {
                                    tr("Show formatted output")
                                } else {
                                    tr("Show text output")
                                })
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |reader, _, window, cx| {
                                    if !reader.plain_outputs.remove(&index) {
                                        reader.plain_outputs.insert(index);
                                    }
                                    if reader.selection.switch(index) {
                                        if let Some(callback) = &reader.selection_callback {
                                            callback("", window, cx);
                                        }
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    if show_plain {
                        block.child(
                            surfaces::markdown(
                                SharedString::from(format!("notebook-plain-{index}")),
                                crate::present::fenced(
                                    plain.as_deref().unwrap_or_default(),
                                    "text",
                                ),
                                window,
                                cx,
                            )
                            .selectable(true)
                            .on_selection(cx.listener(
                                move |reader, text: &str, window, cx| {
                                    reader.select_part(epoch, index, true, text, window, cx)
                                },
                            )),
                        )
                    } else {
                        block.child(
                            TextView::html(
                                SharedString::from(format!("notebook-html-{index}")),
                                text.clone(),
                                window,
                                cx,
                            )
                            .style(surfaces::text_style())
                            .selectable(true)
                            .on_selection(cx.listener(
                                move |reader, text: &str, window, cx| {
                                    reader.select_part(epoch, index, false, text, window, cx)
                                },
                            )),
                        )
                    }
                }
                Shown::Notice(text) => div()
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::i18n::host(text)),
                Shown::Animated(uri, ratio) => div()
                    .flex_shrink_0()
                    .w_full()
                    .relative()
                    .pb(relative(*ratio))
                    .child(
                        img(uri.clone())
                            .id(("notebook-animation", index))
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
                Shown::Image(image, ratio) => div()
                    .flex_shrink_0()
                    .w_full()
                    .relative()
                    .pb(relative(*ratio))
                    .child(
                        img(image.clone())
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            });
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::{InlineImages, NativeImage};
    use gpui::{Image, Resource};
    use std::{collections::HashMap, sync::Arc};
    use wisp_dto::notebook_preview::ATTACHMENT_URI_PREFIX;

    #[test]
    fn notebook_relative_image_reads_stop_when_the_preview_is_released() {
        use super::PreviewLifetime;
        use std::sync::atomic::{AtomicBool, Ordering};
        let first = PreviewLifetime(Arc::new(AtomicBool::new(false)));
        let worker = first.0.clone();
        assert!(!worker.load(Ordering::Relaxed));
        drop(first);
        assert!(worker.load(Ordering::Relaxed));
        let reopened = PreviewLifetime(Arc::new(AtomicBool::new(false)));
        assert!(!reopened.0.load(Ordering::Relaxed));
        assert!(!Arc::ptr_eq(&worker, &reopened.0));
    }

    #[test]
    fn notebook_animation_starts_on_first_use_keeps_timing_and_stops() {
        use std::time::{Duration, Instant};
        let frames = vec![Arc::new(Image::empty()), Arc::new(Image::empty())];
        let mut source = NativeImage::Animated {
            frames: frames.clone(),
            delays: vec![50, 150],
            total_plays: Some(2),
            started: None,
        };
        let start = Instant::now();
        let (index, image, playing) = source.frame(start);
        assert_eq!((index, playing), (0, true));
        assert!(Arc::ptr_eq(&image, &frames[0]));
        assert_eq!(source.frame(start + Duration::from_millis(50)).0, 1);
        assert_eq!(source.frame(start + Duration::from_millis(200)).0, 0);
        let (index, image, playing) = source.frame(start + Duration::from_millis(400));
        assert_eq!((index, playing), (1, false));
        assert!(Arc::ptr_eq(&image, &frames[1]));
        assert!(!source.frame(start + Duration::from_secs(10)).2);
        // Reopening creates a new source and starts at its first frame.
        let mut reopened = NativeImage::Animated {
            frames,
            delays: vec![50, 150],
            total_plays: Some(2),
            started: None,
        };
        assert_eq!(reopened.frame(start + Duration::from_secs(10)).0, 0);
    }

    #[test]
    fn notebook_html_images_use_the_same_preview_local_registry_as_markdown() {
        use wisp_dto::notebook_preview::{
            AnimatedAttachment, Animation, AnimationFrame, Attachment,
        };
        let mut cache = InlineImages {
            sources: HashMap::new(),
            rendered: HashMap::new(),
        };
        let still_uri = format!("{ATTACHMENT_URI_PREFIX}1");
        let animated_uri = format!("{ATTACHMENT_URI_PREFIX}2");
        cache.insert_embedded(
            vec![Attachment {
                uri: still_uri.clone(),
                png: vec![],
            }],
            vec![AnimatedAttachment {
                uri: animated_uri.clone(),
                image: Animation {
                    width: 2,
                    height: 1,
                    frames: vec![AnimationFrame {
                        png: vec![],
                        delay_millis: 100,
                    }],
                    total_plays: Some(1),
                },
            }],
        );
        assert!(matches!(cache.sources[&still_uri], NativeImage::Still(_)));
        assert!(
            matches!(&cache.sources[&animated_uri], NativeImage::Animated {frames,delays,total_plays:Some(1),started:None} if frames.len()==1 && delays==&[100])
        );
        assert_eq!(
            cache.source_key(&Resource::Uri(still_uri.clone().into())),
            Some(still_uri.as_str())
        );
        assert_eq!(
            cache.source_key(&Resource::Uri(animated_uri.clone().into())),
            Some(animated_uri.as_str())
        );
        assert!(
            cache
                .source_key(&Resource::Uri("data:image/png;base64,AAAA".into()))
                .is_none()
        );
    }

    #[test]
    fn notebook_attachment_cache_only_resolves_registered_in_memory_images() {
        let image = Arc::new(Image::empty());
        let mut cache = InlineImages {
            sources: HashMap::new(),
            rendered: HashMap::new(),
        };
        let uri = Resource::Uri(format!("{ATTACHMENT_URI_PREFIX}3").into());
        assert!(cache.source_key(&uri).is_none());
        cache.sources.insert(
            format!("{ATTACHMENT_URI_PREFIX}3"),
            NativeImage::Still(image.clone()),
        );
        let key = cache.source_key(&uri).unwrap();
        let resolved = &cache.sources[key].frames()[0];
        assert_eq!(key, "wisp-notebook-attachment:3");
        assert!(Arc::ptr_eq(resolved, &image));
        for resource in [
            Resource::Uri(format!("{ATTACHMENT_URI_PREFIX}99").into()),
            Resource::Uri("https://example.invalid/image.png".into()),
            Resource::Uri("file:///private/image.png".into()),
            Resource::Uri("attachment:../../image.png".into()),
            Resource::Path(std::path::PathBuf::from("C:/private/image.png").into()),
            Resource::Embedded("image.png".into()),
        ] {
            assert!(cache.source_key(&resource).is_none());
        }
        cache.sources.clear();
        assert!(cache.source_key(&uri).is_none());
    }
}
