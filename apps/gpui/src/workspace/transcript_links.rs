use super::{Workspace, surfaces};
use crate::{centre::Snapshot, compose, favorites, i18n::tr};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    text::TextView,
};
use wisp_dto::{MessageResource, native_conversations::Item};

#[derive(Debug, PartialEq, Eq)]
enum Destination {
    Snapshot(Snapshot),
    Workspace(String),
    Website(String),
    Unavailable(String),
}

fn resolve(url: &str, links: &[MessageResource], seq: Option<i64>) -> Destination {
    if let Some(link) = links.iter().find(|link| link.original_reference == url) {
        if let (Some(seq), Some(version)) = (seq, &link.artifact_version_id)
            && link.status == "ready"
        {
            return Destination::Snapshot(Snapshot {
                name: link.display_name.clone(),
                version: version.clone(),
                binding: Some((seq, link.id.clone())),
            });
        }
        return Destination::Unavailable(
            link.error
                .clone()
                .unwrap_or_else(|| tr("Unavailable").into()),
        );
    }
    if let Ok(parsed) = url::Url::parse(url)
        && matches!(parsed.scheme(), "https" | "http")
        && parsed.host().is_some()
    {
        return Destination::Website(parsed.into());
    }
    // Old transcripts can lack bindings. Only project-relative paths may
    // be sent to the workspace preview, whose host checks the canonical path.
    let path = url.strip_prefix("./").unwrap_or(url);
    if !path.is_empty()
        && !path.starts_with(['/', '#', '?'])
        && !path.contains([':', '\\', '\0'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
    {
        return Destination::Workspace(path.replace("%20", " "));
    }
    Destination::Unavailable(tr("This link cannot be opened here.").into())
}

impl Workspace {
    pub(super) fn transcript_text(
        &self,
        id: SharedString,
        text: String,
        item: &Item,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TextView {
        let links = item.resources.clone();
        let seq = item.seq;
        let selection = self.state.selection();
        let passage_owner = selection.clone();
        let view = cx.weak_entity();
        let text_view = surfaces::markdown(id, text, window, cx)
            .selectable(true)
            .excerpt_marks(self.excerpt_marks.clone())
            .on_link(move |url, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if !this.state.current(&selection) {
                        return;
                    }
                    match resolve(url, &links, seq) {
                        Destination::Snapshot(snapshot) => this.open_snapshot(snapshot, window, cx),
                        Destination::Workspace(path) => this.open_in_centre(path, window, cx),
                        Destination::Unavailable(error) => {
                            this.error = Some(error);
                            cx.notify();
                        }
                        Destination::Website(url) => {
                            let choice = window.prompt(
                                PromptLevel::Info,
                                tr("Open link in browser?"),
                                Some(&url),
                                &[
                                    PromptButton::Cancel(tr("Cancel").into()),
                                    PromptButton::Ok(tr("Open").into()),
                                ],
                                cx,
                            );
                            cx.spawn(async move |_, cx| {
                                if choice.await == Ok(1) {
                                    let _ = cx.update(|cx| cx.open_url(&url));
                                }
                            })
                            .detach();
                        }
                    }
                });
            })
            .on_selection(cx.listener(move |this, text: &str, _, cx| {
                if !this.state.current(&passage_owner) {
                    return;
                }
                let selected = (!text.trim().is_empty()).then(|| text.to_owned());
                if this.selected_passage != selected {
                    this.layers
                        .close(crate::layers::Layer::TranscriptSelectionActions);
                }
                this.selected_passage = selected;
                cx.notify();
            }));
        let Some((target, passage)) = self
            .precise_reveal
            .as_ref()
            .filter(|(target, _)| Some(*target) == seq)
        else {
            return text_view;
        };
        let target = *target;
        let request = self.reveal_request;
        let selection = self.state.selection();
        let owner = cx.weak_entity();
        text_view.locate_excerpt(passage.clone(), move |position, _, cx| {
            let owner = owner.clone();
            let selection = selection.clone();
            // TextView reports during paint. Changing list state waits until
            // the frame ends and is still bound to this explicit request.
            cx.defer(move |cx| {
                let _ = owner.update(cx, |this, cx| {
                    if this.reveal_request != request || !this.state.current(&selection)
                        || !this.precise_reveal.as_ref().is_some_and(|(seq, _)| *seq == target) {
                        return;
                    }
                    let offset = position.and_then(|point| {
                        let row = this.rows.iter().position(|item| item.seq == Some(target)
                            && matches!(item.role.as_str(), "user" | "assistant"))?;
                        let bounds = this.list.bounds_for_item(row)?;
                        let offset = favorites::excerpt_scroll_offset(bounds.top().into(), bounds.size.height.into(), point.y.into())?;
                        Some(ListOffset { item_ix: row, offset_in_item: px(offset) })
                    });
                    this.precise_reveal = None;
                    if let Some(offset) = offset {
                        this.list.scroll_to(offset);
                    } else {
                        this.notice = Some(tr("The message was found, but this excerpt could not be positioned precisely.").into());
                    }
                    cx.notify();
                });
            });
        })
    }

    pub(super) fn passage_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.selection_popup.visible(
            self.layers
                .contains(crate::layers::Layer::TranscriptSelectionActions),
        ) {
            return None;
        }
        let text = self.selected_passage.as_deref()?;
        let excerpt: String = text.lines().next()?.chars().take(60).collect();
        let saved = favorites::saved_id(&self.saved, text).is_some();
        let quick_selection = text.to_owned();
        let quick_owner = self.state.selection();
        let copied = text.to_owned();
        let copy_owner = quick_owner.clone();
        Some(
            div()
                .h_flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .child(div().flex_1().min_w_0().truncate().child(excerpt))
                .child(
                    Button::new("copy-passage")
                        .label(tr("Copy selected text"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.state.current(&copy_owner) {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                                this.layers
                                    .close(crate::layers::Layer::TranscriptSelectionActions);
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("quote-passage")
                        .label(tr("Add to chat"))
                        .small()
                        .ghost()
                        .disabled(self.read_only().is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.layers
                                .close(crate::layers::Layer::TranscriptSelectionActions);
                            if let Some(text) = this.selected_passage.take() {
                                let draft =
                                    compose::with_quote(&this.composer.read(cx).value(), &text);
                                this.state.save_draft(draft.clone());
                                this.fill_composer(draft, window, cx);
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("quick-action-passage")
                        .label(tr("Quick actions"))
                        .small()
                        .ghost()
                        .disabled(self.read_only().is_some() || self.quick_submissions.busy())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.layers
                                .close(crate::layers::Layer::TranscriptSelectionActions);
                            if this.state.current(&quick_owner) {
                                this.open_passage_quick_actions(
                                    wisp_dto::QuickActionSelection {
                                        selection: quick_selection.clone(),
                                        source_path: None,
                                    },
                                    window,
                                    cx,
                                );
                            }
                        })),
                )
                .child(
                    Button::new("ask-passage")
                        .label(tr("Ask aside about this"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.layers
                                .close(crate::layers::Layer::TranscriptSelectionActions);
                            if let Some(text) = this.selected_passage.take() {
                                this.ask_aside_about_text(&text, window, cx);
                            }
                        })),
                )
                .child(
                    Button::new("save-passage")
                        .label(if saved {
                            tr("Remove highlight")
                        } else {
                            tr("Save highlight")
                        })
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.layers
                                .close(crate::layers::Layer::TranscriptSelectionActions);
                            if let Some(text) = this.selected_passage.take() {
                                this.star_passage(text, window, cx);
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("clear-passage")
                        .label(tr("Clear selection"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.layers
                                .close(crate::layers::Layer::TranscriptSelectionActions);
                            this.selected_passage = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Destination, MessageResource, resolve};
    #[test]
    fn chat_links_prefer_the_bound_version_and_open_only_known_destinations() {
        let mut link: MessageResource = serde_json::from_value(serde_json::json!({
            "id":"l1","ordinal":0,"originalReference":"plot.pdf","artifactVersionId":"v1",
            "displayName":"plot.pdf","kind":"file","mimeType":"application/pdf","status":"ready"
        }))
        .unwrap();
        assert!(
            matches!(resolve("plot.pdf", std::slice::from_ref(&link), Some(3)), Destination::Snapshot(s) if s.version == "v1" && s.binding == Some((3, "l1".into())))
        );
        link.status = "failed".into();
        assert!(matches!(
            resolve("plot.pdf", &[link], Some(3)),
            Destination::Unavailable(_)
        ));
        assert_eq!(
            resolve("./old%20file.txt", &[], None),
            Destination::Workspace("old file.txt".into())
        );
        assert!(matches!(
            resolve("https://example.org/p", &[], None),
            Destination::Website(_)
        ));
        for target in [
            "file:///C:/private",
            "../x",
            "//external/file",
            "javascript:alert(1)",
            "#heading",
        ] {
            assert!(
                matches!(resolve(target, &[], None), Destination::Unavailable(_)),
                "{target}"
            );
        }
    }
}
