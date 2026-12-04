//! Read-only versions opened from the transcript or a project's saved outputs.
use super::{Workspace, favorites_view::image_format, surfaces};
use crate::{backend::receive, centre::Snapshot, i18n::tr};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use std::sync::Arc;
use wisp_server::desktop::{SnapshotBody, SnapshotPreview};

pub(super) struct Preview {
    source: Option<String>,
    body: Body,
}

enum Body {
    Text(String),
    Pdf(Entity<super::pdf_reader::Reader>),
    Pictures(Vec<Arc<Image>>),
}

impl Preview {
    fn from_snapshot(preview: SnapshotPreview, cx: &mut App) -> Result<Self, String> {
        let body = match preview.body {
            SnapshotBody::Text(text) => Body::Text(text),
            SnapshotBody::Media { mime, bytes } if mime == "application/pdf" => {
                Body::Pdf(super::pdf_reader::Reader::open(bytes, cx))
            }
            SnapshotBody::Media { mime, bytes } => {
                let format = image_format(Some(&mime))
                    .ok_or_else(|| tr("This kind of picture cannot be shown here.").to_owned())?;
                Body::Pictures(vec![Arc::new(Image::from_bytes(format, bytes))])
            }
        };
        Ok(Self {
            source: preview.source,
            body,
        })
    }
}

impl Workspace {
    pub(super) fn shown_snapshot(&self) -> Option<&Snapshot> {
        self.centre
            .of(self.state.session.as_deref()?)?
            .shown_snapshot()
    }

    pub(super) fn open_snapshot(
        &mut self,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.state.session.as_deref() else {
            return;
        };
        self.centre.of_mut(session).open_snapshot(snapshot);
        self.show_centre_document(window, cx);
        cx.notify();
    }

    pub(super) fn load_snapshot(
        &mut self,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.state.selection();
        let (Some(project), Some(session)) = (selection.project.clone(), selection.session.clone())
        else {
            return;
        };
        let binding = snapshot
            .binding
            .clone()
            .map(|(seq, link)| (session, seq, link));
        let reply = self
            .backend
            .snapshot_preview(project, snapshot.version.clone(), binding);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update(cx, |this, cx| {
                if this.state.current(&selection) && this.shown_snapshot() == Some(&snapshot) {
                    this.snapshot_preview =
                        Some(result.and_then(|preview| Preview::from_snapshot(preview, cx)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn resource_buttons(
        &self,
        item: &wisp_dto::native_conversations::Item,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        item.resources
            .iter()
            .map(|link| {
                let button =
                    Button::new(SharedString::from(format!("message-resource-{}", link.id)))
                        .label(link.display_name.clone())
                        .xsmall()
                        .outline();
                if let (Some(version), Some(seq)) = (&link.artifact_version_id, item.seq)
                    && link.status == "ready"
                {
                    let snapshot = Snapshot {
                        name: link.display_name.clone(),
                        version: version.clone(),
                        binding: Some((seq, link.id.clone())),
                    };
                    button
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_snapshot(snapshot.clone(), window, cx)
                        }))
                        .into_any_element()
                } else {
                    div()
                        .text_xs()
                        .child(format!(
                            "{} · {}",
                            link.display_name,
                            link.error.as_deref().unwrap_or(tr("Unavailable"))
                        ))
                        .into_any_element()
                }
            })
            .collect()
    }

    pub(super) fn render_snapshot(
        &self,
        snapshot: &Snapshot,
        split: AnyElement,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut header = surfaces::bar("snapshot-header", cx)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("Snapshot")),
            )
            .child(div().flex_1().child(snapshot.name.clone()));
        let mut content = div()
            .id("snapshot-content")
            .flex_1()
            .min_h_0()
            .p_3()
            .v_flex()
            .gap_2()
            .overflow_y_scroll();
        match &self.snapshot_preview {
            Some(Ok(preview)) => {
                if let Some(source) = preview.source.clone() {
                    header = header.child(
                        Button::new("snapshot-source")
                            .xsmall()
                            .ghost()
                            .label(tr("Open workspace file"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_in_centre(source.clone(), window, cx)
                            })),
                    );
                }
                content = match &preview.body {
                    Body::Pdf(reader) => content.child(reader.clone()),
                    Body::Pictures(images) => content.children(images.iter().map(|image| {
                        img(image.clone())
                            .w_full()
                            .flex_none()
                            .object_fit(ObjectFit::Contain)
                    })),
                    Body::Text(text) => content.child(text.clone()),
                };
            }
            Some(Err(error)) => content = content.child(error.clone()),
            None => content = content.child(tr("Loading…")),
        }
        div()
            .v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .child(header.child(split))
            .child(content)
    }
}
