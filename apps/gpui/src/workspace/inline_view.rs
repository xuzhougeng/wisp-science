//! Pictures under the answers that point at them: reading them from the
//! project and drawing them.
use std::sync::Arc;

use gpui::{prelude::*, *};

use super::{Workspace, favorites_view::image_format};
use crate::centre::Snapshot;
use crate::{backend::receive, i18n::tr, inline};
use wisp_dto::native_conversations::Item;

#[derive(Clone)]
enum Picture {
    File(String),
    Bound(Snapshot),
}

impl Picture {
    fn key(&self) -> String {
        match self {
            Self::File(path) => path.clone(),
            Self::Bound(snapshot) => format!("\0image:{}", snapshot.version),
        }
    }
}

fn referenced(item: &Item) -> Vec<Picture> {
    if item.resources.is_empty() {
        return inline::pictures(&item.text)
            .into_iter()
            .map(Picture::File)
            .collect();
    }
    item.resources
        .iter()
        .filter(|link| link.status == "ready" && link.mime_type.starts_with("image/"))
        .filter_map(|link| {
            Some(Picture::Bound(Snapshot {
                name: link.display_name.clone(),
                version: link.artifact_version_id.clone()?,
                binding: Some((item.seq?, link.id.clone())),
            }))
        })
        .collect()
}

impl Workspace {
    /// Reads the pictures the loaded answers point at and that are not
    /// known yet. Each is asked for once; one that cannot be read is
    /// simply not shown.
    pub(super) fn load_inline_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        let wanted: Vec<Picture> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, item)| item.role == "assistant")
            .flat_map(|(index, item)| {
                referenced(item).into_iter().chain(
                    inline::written(&self.rows, index, &self.recorded_pictures(index))
                        .into_iter()
                        .map(Picture::File),
                )
            })
            .filter(|picture| !self.inline_images.contains_key(&picture.key()))
            .collect();
        for picture in wanted {
            let path = picture.key();
            if self.inline_images.len() >= inline::KEPT || self.inline_images.contains_key(&path) {
                continue;
            }
            self.inline_images.insert(path.clone(), None);
            let project = project.clone();
            let backend = self.backend.clone();
            let selection = self.state.selection();
            cx.spawn_in(window, async move |this, cx| {
                let result = match picture {
                    Picture::File(path) => {
                        receive(backend.project_image(project.clone(), path)).await
                    }
                    Picture::Bound(snapshot) => {
                        let binding = snapshot
                            .binding
                            .and_then(|(seq, link)| Some((selection.session.clone()?, seq, link)));
                        let Some(binding) = binding else { return };
                        match receive(backend.snapshot_preview(
                            project.clone(),
                            snapshot.version,
                            Some(binding),
                        ))
                        .await
                        {
                            Ok(wisp_server::desktop::SnapshotPreview {
                                body: wisp_server::desktop::SnapshotBody::Media { mime, bytes },
                                ..
                            }) => Ok((mime, bytes)),
                            _ => return,
                        }
                    }
                };
                let _ = this.update(cx, |this, cx| {
                    if this.state.project.as_deref() != Some(project.as_str()) {
                        return;
                    }
                    let Ok((kind, bytes)) = result else {
                        return;
                    };
                    let Some(format) = image_format(Some(&kind)) else {
                        return;
                    };
                    this.inline_images.insert(
                        path.clone(),
                        Some(Arc::new(Image::from_bytes(format, bytes))),
                    );
                    // The rows that show it are taller now.
                    for (index, item) in this.rows.iter().enumerate() {
                        let shows = item.role == "assistant"
                            && (referenced(item).iter().any(|picture| picture.key() == path)
                                || inline::written(
                                    &this.rows,
                                    index,
                                    &this.recorded_pictures(index),
                                )
                                .contains(&path));
                        if shows {
                            this.list.splice(index..index + 1, 1);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// The pictures the turn an answer closes wrote, or recorded as its
    /// artifacts, and the answer does not show, under it, as the WebView
    /// shows a turn's files.
    pub(super) fn written_pictures(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        self.pictures(
            inline::written(&self.rows, index, &self.recorded_pictures(index))
                .into_iter()
                .map(Picture::File)
                .collect(),
            cx,
        )
    }

    /// The pictures an answer points at that have been read, in order.
    /// Clicking one opens it in the Files tab, larger.
    pub(super) fn inline_pictures(
        &self,
        item: &Item,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        self.pictures(referenced(item), cx)
    }

    fn pictures(&self, paths: Vec<Picture>, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        paths
            .into_iter()
            .filter_map(|picture| {
                let path = picture.key();
                let image = self.inline_images.get(&path)?.clone()?;
                let tip = match picture {
                    Picture::File(_) => tr("Open it in Files"),
                    Picture::Bound(_) => tr("Snapshot"),
                };
                Some(
                    div()
                        .id(SharedString::from(format!("inline-picture-{path}")))
                        .py_1()
                        .cursor_pointer()
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| match &picture {
                            Picture::File(path) => this.reveal_file(path.clone(), window, cx),
                            Picture::Bound(snapshot) => {
                                this.open_snapshot(snapshot.clone(), window, cx)
                            }
                        }))
                        .child(
                            img(image)
                                .max_w(px(640.))
                                .max_h(px(420.))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
            })
            .collect()
    }
}
