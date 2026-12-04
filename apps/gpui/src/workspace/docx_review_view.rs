use crate::{
    backend::{Backend, receive},
    i18n::{fill, tr},
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_dto::{
    DocxChangeKind, DocxReviewAction, DocxReviewSelection, DocxReviewSnapshot,
    NativeDocxReviewRequest,
};

pub(super) struct Review {
    backend: Backend,
    project: String,
    session: Option<String>,
    path: String,
    snapshot: Option<DocxReviewSnapshot>,
    busy: bool,
    error: Option<String>,
}

impl super::Workspace {
    pub(super) fn with_docx_review(
        &self,
        path: &str,
        preview: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(project) = self.state.project.clone() else {
            return preview;
        };
        let session = self.state.session.clone();
        let review = self.docx_review.as_ref().filter(|review| {
            let review = review.read(cx);
            review.project == project && review.path == path && review.session == session
        });
        let path = path.to_owned();
        let open = review.is_some();
        let body = review
            .cloned()
            .map(IntoElement::into_any_element)
            .unwrap_or(preview);
        let button = Button::new("docx-review-toggle")
            .xsmall()
            .ghost()
            .label(if open {
                tr("Show the text")
            } else {
                tr("Review tracked changes")
            })
            .on_click(cx.listener(move |workspace, _, window, cx| {
                if open {
                    let beside = !workspace.preview_in_centre();
                    workspace.load_file(path.clone(), beside, window, cx);
                } else {
                    let backend = workspace.backend.clone();
                    workspace.docx_review = Some(cx.new(|cx| {
                        let mut view = Review {
                            backend,
                            project: project.clone(),
                            session: session.clone(),
                            path: path.clone(),
                            snapshot: None,
                            busy: false,
                            error: None,
                        };
                        view.request(None, cx);
                        view
                    }));
                    cx.notify();
                }
            }));
        div()
            .v_flex()
            .flex_1()
            .min_h_0()
            .child(div().h_flex().justify_end().child(button))
            .child(body)
            .into_any_element()
    }
}

impl Review {
    fn request(
        &mut self,
        change: Option<(DocxReviewSelection, DocxReviewAction)>,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let mut request = NativeDocxReviewRequest {
            session_id: self.session.clone(),
            path: self.path.clone(),
            source_sha256: None,
            selection: None,
            action: None,
        };
        if let Some((selection, action)) = change {
            let Some(snapshot) = self.snapshot.as_ref().filter(|snapshot| snapshot.writable) else {
                return;
            };
            request.source_sha256 = Some(snapshot.source_sha256.clone());
            request.selection = Some(selection);
            request.action = Some(action);
        }
        self.busy = true;
        self.error = None;
        let reply = self.backend.review_docx(self.project.clone(), request);
        cx.spawn(async move |this, cx| {
            let response = receive(reply).await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match response {
                    Ok(snapshot) => view.snapshot = Some(snapshot),
                    Err(error) => view.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn action(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        selection: DocxReviewSelection,
        action: DocxReviewAction,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .xsmall()
            .outline()
            .label(tr(label))
            .disabled(
                self.busy
                    || self.error.is_some()
                    || !self
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.writable),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.request(Some((selection.clone(), action)), cx)
            }))
    }
}

impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("docx-tracked-changes")
            .v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .p_3();
        let mut bar = div().h_flex().flex_wrap().gap_2().child(
            Button::new("refresh-review")
                .label(tr("Refresh"))
                .ghost()
                .xsmall()
                .disabled(self.busy)
                .on_click(cx.listener(|view, _, _, cx| view.request(None, cx))),
        );
        if let Some(error) = &self.error {
            list = list.child(
                div()
                    .text_color(cx.theme().danger)
                    .child(crate::i18n::host(error)),
            );
        }
        if self.busy {
            list = list.child(tr("Loading…"))
        }
        if let Some(snapshot) = &self.snapshot {
            if snapshot.unsupported_count > 0 {
                list = list.child(fill(
                    tr("{} changes require Word to review."),
                    &[&snapshot.unsupported_count],
                ));
            }
            if snapshot.changes.is_empty() {
                list = list.child(tr("No reviewable changes."));
            }
            for (kind, id, label) in [
                (
                    DocxChangeKind::Deletion,
                    "accept-deletions",
                    "Accept all deletions",
                ),
                (
                    DocxChangeKind::Rewrite,
                    "accept-rewrites",
                    "Accept all rewrites",
                ),
            ] {
                if snapshot.changes.iter().any(|change| change.kind == kind) {
                    bar = bar.child(self.action(
                        id,
                        label,
                        DocxReviewSelection::Kind(kind),
                        DocxReviewAction::Accept,
                        cx,
                    ));
                }
            }
            for (i, change) in snapshot.changes.iter().enumerate() {
                let selection = DocxReviewSelection::Change(change.id.clone());
                let row = div()
                    .v_flex()
                    .gap_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .py_2()
                    .child(div().text_xs().child(format!(
                        "{}  {}  {}",
                        change.paragraph_id, change.author, change.date
                    )))
                    .when(!change.old.is_empty(), |row| {
                        row.child(fill(tr("Original · {}"), &[&change.old]))
                    })
                    .when(!change.new.is_empty(), |row| {
                        row.child(fill(tr("Proposed · {}"), &[&change.new]))
                    })
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(self.action(
                                ("accept-change", i),
                                "Accept",
                                selection.clone(),
                                DocxReviewAction::Accept,
                                cx,
                            ))
                            .child(self.action(
                                ("reject-change", i),
                                "Reject",
                                selection,
                                DocxReviewAction::Reject,
                                cx,
                            )),
                    );
                list = list.child(row);
            }
        }
        div().v_flex().flex_1().min_h_0().child(bar).child(list)
    }
}
