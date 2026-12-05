//! Native image/video configuration. These are tools' models, separate from
//! the conversation model list. The page is inline inside Settings.
use super::{
    Workspace,
    settings_sections::{setting, stacked_setting},
    surfaces,
};
use crate::{backend::receive, i18n::tr, layers::Layer};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    input::InputState,
};
use wisp_dto::media_generation::{
    MediaConfiguration, MediaKind, MediaLibraryProfile, MediaProfile, MediaSettings,
};

const URL: usize = 0;
const MODEL: usize = 1;
const ROUTE: usize = 2;
const KEY: usize = 3;
const USER_AGENT: usize = 4;
const SESSION_HEADER: usize = 5;
const SIZE: usize = 6;
const QUALITY: usize = 7;
const ASPECT: usize = 8;
const RESOLUTION: usize = 9;
const DURATION: usize = 10;

pub(super) struct Form {
    saved: MediaProfile,
    label: Entity<InputState>,
    draft: MediaConfiguration,
    fields: [Entity<InputState>; 11],
    busy: bool,
    note: Option<String>,
}
pub(super) struct Editor {
    kind: MediaKind,
    forms: [Form; 2],
    loading: bool,
    load_seq: u64,
    settings: MediaSettings,
    pub(super) removing: Option<(MediaKind, String)>,
    _subscriptions: Vec<Subscription>,
}
fn index(kind: MediaKind) -> usize {
    match kind {
        MediaKind::Image => 0,
        MediaKind::Video => 1,
    }
}
impl Editor {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let forms: [Form; 2] = std::array::from_fn(|_| Form {
            saved: Default::default(),
            label: cx.new(|cx| InputState::new(window, cx)),
            draft: Default::default(),
            busy: false,
            note: None,
            fields: std::array::from_fn(|i| {
                cx.new(|cx| InputState::new(window, cx).masked(i == KEY))
            }),
        });
        // The available options depend on the model ID, including when it is
        // typed into an otherwise unchanged form.
        let subscriptions = forms
            .iter()
            .map(|form| cx.observe(&form.fields[MODEL], |_, _, cx| cx.notify()))
            .collect();
        Self {
            kind: MediaKind::Image,
            loading: false,
            load_seq: 0,
            forms,
            settings: Default::default(),
            removing: None,
            _subscriptions: subscriptions,
        }
    }
}

enum LibraryChange {
    Select(Option<String>),
    Remove(String),
}

fn shown(settings: &MediaSettings, kind: MediaKind, edited: &str) -> MediaProfile {
    settings
        .profiles
        .iter()
        .find(|p| p.kind == kind && p.profile.id == edited)
        .or_else(|| {
            settings
                .profiles
                .iter()
                .find(|p| p.kind == kind && p.profile.id == settings.profile(kind).id)
        })
        .or_else(|| settings.profiles.iter().find(|p| p.kind == kind))
        .map(|p| p.profile.clone())
        .unwrap_or_default()
}

fn record_saved(settings: &mut MediaSettings, kind: MediaKind, profile: MediaProfile) {
    if settings.profile(kind).id == profile.id {
        match kind {
            MediaKind::Image => settings.image = profile.clone(),
            MediaKind::Video => settings.video = profile.clone(),
        }
    }
    if let Some(row) = settings
        .profiles
        .iter_mut()
        .find(|p| p.profile.id == profile.id)
    {
        row.profile = profile;
    } else {
        settings
            .profiles
            .push(MediaLibraryProfile { kind, profile });
    }
}

fn values(kind: MediaKind, config: &MediaConfiguration) -> [String; 11] {
    let (user_agent, header, aspect, resolution) = match kind {
        MediaKind::Image => (
            &config.image.user_agent,
            &config.image.session_header_name,
            &config.image.aspect_ratio,
            &config.image.resolution,
        ),
        MediaKind::Video => (
            &config.video.user_agent,
            &config.video.session_header_name,
            &config.video.aspect_ratio,
            &config.video.resolution,
        ),
    };
    [
        config.api_url.clone(),
        config.model.clone(),
        config.proxy.clone(),
        String::new(),
        user_agent.clone(),
        header.clone(),
        config.image.size.clone(),
        config.image.quality.clone(),
        aspect.clone(),
        resolution.clone(),
        config.video.duration_secs.to_string(),
    ]
}

/// The same form logic is testable without a window. Secrets stay outside the
/// configuration and a blank key means preserve the saved key.
fn typed(
    kind: MediaKind,
    mut config: MediaConfiguration,
    values: [String; 11],
) -> Result<(MediaConfiguration, Option<String>), String> {
    config.api_url = values[URL].trim().into();
    config.model = values[MODEL].trim().into();
    config.proxy = values[ROUTE].trim().into();
    match kind {
        MediaKind::Image => {
            config.image.user_agent = values[USER_AGENT].clone();
            config.image.session_header_name = values[SESSION_HEADER].clone();
            config.image.size = values[SIZE].clone();
            config.image.quality = values[QUALITY].clone();
            config.image.aspect_ratio = values[ASPECT].clone();
            config.image.resolution = values[RESOLUTION].clone();
        }
        MediaKind::Video => {
            config.video.user_agent = values[USER_AGENT].clone();
            config.video.session_header_name = values[SESSION_HEADER].clone();
            config.video.aspect_ratio = values[ASPECT].clone();
            config.video.resolution = values[RESOLUTION].clone();
            config.video.duration_secs = values[DURATION]
                .trim()
                .parse()
                .map_err(|_| "Video duration must be between 1 and 15 seconds".to_owned())?;
        }
    }
    let key = values[KEY].trim();
    Ok((config, (!key.is_empty()).then(|| key.to_owned())))
}

impl Workspace {
    fn show_media_profile(
        &mut self,
        kind: MediaKind,
        profile: MediaProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = &mut self.media_editor.forms[index(kind)];
        form.label.update(cx, |input, cx| {
            input.set_value(profile.label.clone(), window, cx)
        });
        for (field, value) in form.fields.iter().zip(values(kind, &profile.config)) {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        form.draft = profile.config.clone();
        form.saved = profile;
        form.note = None;
    }
    pub(super) fn load_media_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Returning to the page during a save must not restore an older draft.
        if self.media_editor.forms.iter().any(|form| form.busy) {
            return;
        }
        self.media_editor.loading = true;
        self.media_editor.removing = None;
        self.layers.close(Layer::ConfirmRemoveMedia);
        self.media_editor.load_seq += 1;
        let seq = self.media_editor.load_seq;
        let reply = self.backend.media_settings();
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.media_editor.load_seq != seq {
                    return;
                }
                this.media_editor.loading = false;
                match result {
                    Ok(settings) => {
                        for kind in MediaKind::ALL {
                            let profile = shown(
                                &settings,
                                kind,
                                &this.media_editor.forms[index(kind)].saved.id,
                            );
                            this.show_media_profile(kind, profile, window, cx);
                        }
                        this.media_editor.settings = settings;
                    }
                    Err(error) => this.settings_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn change_media_model(
        &mut self,
        test: bool,
        forget: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_editor.forms.iter().any(|form| form.busy) {
            return;
        }
        let kind = self.media_editor.kind;
        let form = &mut self.media_editor.forms[index(kind)];
        if form.busy || self.media_editor.loading {
            return;
        }
        let input = if forget {
            let mut config = form.saved.config.clone();
            config.enabled = false;
            Ok((config, Some(String::new())))
        } else {
            typed(
                kind,
                form.draft.clone(),
                form.fields
                    .each_ref()
                    .map(|field| field.read(cx).value().to_string()),
            )
        };
        let (config, key) = match input {
            Ok(input) => input,
            Err(error) => {
                self.settings_error = Some(error);
                return cx.notify();
            }
        };
        form.busy = true;
        form.note = None;
        let id = (!form.saved.id.is_empty()).then(|| form.saved.id.clone());
        let label = if forget {
            form.saved.label.clone()
        } else {
            form.label.read(cx).value().to_string()
        };
        self.settings_error = None;
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = if test {
                receive(backend.test_media_profile(kind, id, config, key))
                    .await
                    .map(|_| None)
            } else {
                receive(backend.save_media_profile(kind, id, label, config, key))
                    .await
                    .map(Some)
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.media_editor.forms[index(kind)].busy = false;
                match result {
                    Ok(profile) => {
                        if let Some(profile) = profile {
                            record_saved(&mut this.media_editor.settings, kind, profile.clone());
                            this.show_media_profile(kind, profile, window, cx);
                        }
                        this.media_editor.forms[index(kind)].note = Some(
                            tr(if test {
                                "Model access verified; no media was generated"
                            } else {
                                "Saved"
                            })
                            .into(),
                        );
                    }
                    Err(error) => this.settings_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn change_media_library(
        &mut self,
        kind: MediaKind,
        change: LibraryChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_editor.loading || self.media_editor.forms.iter().any(|f| f.busy) {
            return;
        }
        self.media_editor.forms[index(kind)].busy = true;
        self.settings_error = None;
        let edited = self.media_editor.forms[index(kind)].saved.id.clone();
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match change {
                LibraryChange::Select(id) => receive(backend.select_media_profile(kind, id)).await,
                LibraryChange::Remove(id) => receive(backend.delete_media_profile(kind, id)).await,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.media_editor.forms[index(kind)].busy = false;
                match result {
                    Ok(settings) => {
                        let profile = shown(&settings, kind, &edited);
                        this.media_editor.settings = settings;
                        this.show_media_profile(kind, profile, window, cx);
                        this.media_editor.removing = None;
                        this.layers.close(Layer::ConfirmRemoveMedia);
                    }
                    Err(error) => this.settings_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn media_library_list(&self, kind: MediaKind, busy: bool, cx: &mut Context<Self>) -> Div {
        let active = self.media_editor.settings.profile(kind);
        let mut list = div().v_flex().gap_2().py_2()
            .child(surfaces::settings_heading(tr("Saved media profiles"), cx))
            .child(surfaces::settings_note_help(tr("Only the selected profile supplies generation tools."), tr("Save configurations here, then choose one to use. Only the selected profile supplies generation tools."), cx));
        for row in self
            .media_editor
            .settings
            .profiles
            .iter()
            .filter(|row| row.kind == kind)
        {
            let profile = &row.profile;
            let selected = active.id == profile.id;
            let edit = profile.clone();
            let use_id = profile.id.clone();
            let remove_id = profile.id.clone();
            let mut card = div()
                .v_flex()
                .gap_1()
                .child(div().text_sm().child(profile.label.clone()))
                .child(surfaces::settings_note(
                    format!(
                        "{}{}",
                        profile.config.model,
                        if selected {
                            if profile.config.enabled {
                                format!(" · {}", tr("Selected"))
                            } else {
                                format!(" · {}", tr("Selected; generation is off"))
                            }
                        } else {
                            String::new()
                        }
                    ),
                    cx,
                ))
                .child(surfaces::settings_note(profile.config.api_url.clone(), cx))
                .child(
                    div()
                        .h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            surfaces::outlined_action(
                                SharedString::from(format!("media-edit-{}", profile.id)),
                                "edit",
                                tr("Edit"),
                                cx,
                            )
                            .disabled(busy)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.media_editor.removing = None;
                                    this.layers.close(Layer::ConfirmRemoveMedia);
                                    this.show_media_profile(kind, edit.clone(), window, cx);
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            surfaces::outlined_action(
                                SharedString::from(format!("media-use-{}", profile.id)),
                                "check",
                                tr("Use for generation"),
                                cx,
                            )
                            .disabled(
                                busy || !profile.has_api_key
                                    || (selected && profile.config.enabled),
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.change_media_library(
                                        kind,
                                        LibraryChange::Select(Some(use_id.clone())),
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        )
                        .child(
                            surfaces::danger_action(
                                SharedString::from(format!("media-remove-{}", profile.id)),
                                "trash",
                                tr("Remove"),
                                cx,
                            )
                            .disabled(busy)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.media_editor.removing = Some((kind, remove_id.clone()));
                                    this.layers.open(Layer::ConfirmRemoveMedia);
                                    cx.notify();
                                },
                            )),
                        ),
                );
            if self.layers.contains(Layer::ConfirmRemoveMedia)
                && self.media_editor.removing.as_ref() == Some(&(kind, profile.id.clone()))
            {
                let id = profile.id.clone();
                card = card
                    .child(surfaces::settings_note(
                        tr("Remove this profile and its key? Generation stops if selected."),
                        cx,
                    ))
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                Button::new("media-remove-confirm")
                                    .label(tr("Remove"))
                                    .danger()
                                    .small()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.change_media_library(
                                            kind,
                                            LibraryChange::Remove(id.clone()),
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                            .child(
                                surfaces::outlined_action(
                                    "media-remove-cancel",
                                    "close",
                                    tr("Cancel"),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.media_editor.removing = None;
                                        this.layers.close(Layer::ConfirmRemoveMedia);
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
            }
            list = list.child(card);
        }
        list.child(
            div()
                .h_flex()
                .gap_2()
                .child(
                    surfaces::outlined_action("media-new", "plus", tr("New profile"), cx)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.media_editor.removing = None;
                            this.layers.close(Layer::ConfirmRemoveMedia);
                            this.show_media_profile(kind, MediaProfile::default(), window, cx);
                            cx.notify();
                        })),
                )
                .child(
                    surfaces::outlined_action(
                        "media-unselect",
                        "stop",
                        tr("Stop using a model"),
                        cx,
                    )
                    .disabled(busy || active.id.is_empty())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_media_library(kind, LibraryChange::Select(None), window, cx)
                    })),
                ),
        )
    }
    pub(super) fn render_media_settings(&self, cx: &mut Context<Self>) -> Div {
        let kind = self.media_editor.kind;
        let form = &self.media_editor.forms[index(kind)];
        let busy = self.media_editor.forms.iter().any(|f| f.busy) || self.media_editor.loading;
        let mut page = self.settings_page(cx)
            .child(surfaces::settings_note_help(tr("Dedicated models for generating images and video."), tr("Configure dedicated media models. Generated PNGs are saved in figures/ and MP4s in media/."), cx))
            .child(surfaces::segmented(MediaKind::ALL.into_iter().map(|pick| {
                surfaces::plain_segment(SharedString::from(format!("media-kind-{}", pick.key())),
                    tr(if pick == MediaKind::Image { "Images" } else { "Videos" }), pick == kind, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.media_editor.kind = pick;
                        this.media_editor.removing = None;
                        this.layers.close(Layer::ConfirmRemoveMedia);
                        cx.notify();
                    })).into_any_element()
            }), cx));
        if self.media_editor.loading {
            return page.child(surfaces::settings_note(tr("Loading…"), cx));
        }
        page = page
            .child(self.media_library_list(kind, busy, cx))
            .child(stacked_setting(
                tr("Profile name"),
                "",
                surfaces::input(&form.label, cx).small().disabled(busy),
                cx,
            ));
        if let Some(problem) = &form.saved.problem {
            page = page.child(surfaces::settings_note(crate::i18n::host(problem), cx));
        }
        page = page.child(setting(
            "Enable generation",
            "",
            surfaces::switch("media-enabled", form.draft.enabled, tr("Enable generation"))
                .disabled(busy)
                .on_change(cx.listener(move |this, _, _, cx| {
                    let draft = &mut this.media_editor.forms[index(kind)].draft;
                    draft.enabled = !draft.enabled;
                    cx.notify();
                })),
            cx,
        ));
        if kind == MediaKind::Image {
            page = page.child(stacked_setting(
                tr("Protocol"),
                "",
                surfaces::segmented(
                    [("openai", "OpenAI compatible"), ("gemini", "Gemini native")]
                        .into_iter()
                        .map(|(provider, label)| {
                            surfaces::plain_segment(
                                SharedString::from(format!("media-protocol-{provider}")),
                                tr(label),
                                if provider == "openai" {
                                    form.draft.image.provider != "gemini"
                                } else {
                                    form.draft.image.provider == "gemini"
                                },
                                cx,
                            )
                            .when(busy, |item| item.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if busy {
                                    return;
                                }
                                this.media_editor.forms[index(kind)].draft.image.provider =
                                    provider.into();
                                cx.notify();
                            }))
                            .into_any_element()
                        }),
                    cx,
                ),
                cx,
            ));
        }
        let mut fields = vec![
            (URL, "API URL"),
            (MODEL, "Model ID"),
            (ROUTE, "Route"),
            (KEY, "API key"),
        ];
        let model = form.fields[MODEL].read(cx).value();
        let grok = wisp_dto::is_grok_imagine_model(&model);
        let gemini =
            form.draft.image.provider == "gemini" || wisp_dto::is_gemini_image_model(&model);
        if kind == MediaKind::Image {
            if !grok && !gemini {
                fields.push((SIZE, "Image size"));
            }
            if !gemini {
                fields.push((QUALITY, "Image quality"));
            }
        }
        if kind == MediaKind::Video || grok || gemini {
            fields.extend([(ASPECT, "Aspect ratio"), (RESOLUTION, "Resolution")]);
        }
        if kind == MediaKind::Video {
            fields.push((DURATION, "Duration (seconds)"));
        }
        fields.extend([
            (USER_AGENT, "User agent"),
            (SESSION_HEADER, "Session header name"),
        ]);
        for (i, label) in fields {
            let note = match i {
                URL => tr("Blank uses the protocol's default endpoint"),
                ROUTE => tr("Blank follows the model route; none connects directly"),
                KEY if form.saved.has_api_key => tr("Key saved; leave blank to keep it"),
                SIZE => "auto, 1024x1024, 1536x1024, 1024x1536",
                QUALITY if grok => "low, medium",
                QUALITY => "auto, low, medium, high",
                RESOLUTION if kind == MediaKind::Video => "480p, 720p, 1080p",
                RESOLUTION if grok => "1k, 2k",
                RESOLUTION => "auto, 1K, 2K, 4K",
                _ => "",
            };
            page = page.child(stacked_setting(
                tr(label),
                note,
                surfaces::input(&form.fields[i], cx).small().disabled(busy),
                cx,
            ));
        }
        let user_agent = match kind {
            MediaKind::Image => form.draft.image.send_user_agent,
            MediaKind::Video => form.draft.video.send_user_agent,
        };
        page = page.child(setting(
            "Send user agent",
            "",
            surfaces::switch("media-user-agent", user_agent, tr("Send user agent"))
                .disabled(busy)
                .on_change(cx.listener(move |this, _, _, cx| {
                    let draft = &mut this.media_editor.forms[index(kind)].draft;
                    match kind {
                        MediaKind::Image => draft.image.send_user_agent = !user_agent,
                        MediaKind::Video => draft.video.send_user_agent = !user_agent,
                    }
                    cx.notify();
                })),
            cx,
        ));
        let send_session = match kind {
            MediaKind::Image => form.draft.image.send_session_id,
            MediaKind::Video => form.draft.video.send_session_id,
        };
        page = page.child(stacked_setting(
            tr("Send session ID"),
            "",
            surfaces::segmented(
                [
                    (None, "Automatic"),
                    (Some(true), "Send"),
                    (Some(false), "Omit"),
                ]
                .into_iter()
                .map(|(pick, label)| {
                    surfaces::plain_segment(
                        SharedString::from(format!("media-session-{label}")),
                        tr(label),
                        pick == send_session,
                        cx,
                    )
                    .when(busy, |item| item.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if busy {
                            return;
                        }
                        let draft = &mut this.media_editor.forms[index(kind)].draft;
                        match kind {
                            MediaKind::Image => draft.image.send_session_id = pick,
                            MediaKind::Video => draft.video.send_session_id = pick,
                        }
                        cx.notify();
                    }))
                    .into_any_element()
                }),
                cx,
            ),
            cx,
        ));
        page = page.child(
            div()
                .h_flex()
                .gap_2()
                .py_3()
                .child(
                    surfaces::outlined_action("media-save", "check", tr("Save"), cx)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.change_media_model(false, false, window, cx)
                        })),
                )
                .child(
                    surfaces::outlined_action("media-test", "refresh", tr("Test"), cx)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.change_media_model(true, false, window, cx)
                        })),
                )
                .child(
                    surfaces::danger_action("media-forget", "trash", tr("Forget key"), cx)
                        .disabled(busy || !form.saved.has_api_key)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.change_media_model(false, true, window, cx)
                        })),
                ),
        );
        if let Some(note) = &form.note {
            page = page.child(surfaces::settings_note(note.clone(), cx));
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DURATION, KEY, MediaConfiguration, MediaKind, MediaProfile, MediaSettings, record_saved,
        shown, typed, values,
    };

    fn profile(id: &str) -> MediaProfile {
        MediaProfile {
            id: id.into(),
            label: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn media_library_save_does_not_select_and_edit_keeps_current_selection() {
        let mut settings = MediaSettings::default();
        record_saved(&mut settings, MediaKind::Image, profile("a"));
        record_saved(&mut settings, MediaKind::Image, profile("b"));
        record_saved(&mut settings, MediaKind::Video, profile("video"));
        assert!(settings.image.id.is_empty());
        assert!(settings.video.id.is_empty());
        settings.image = profile("b");
        let mut changed = profile("b");
        changed.label = "Renamed".into();
        changed.config.enabled = true;
        record_saved(&mut settings, MediaKind::Image, changed.clone());
        assert_eq!(settings.image, changed);
        assert_eq!(settings.profiles.len(), 3);
        assert_eq!(shown(&settings, MediaKind::Image, "a").id, "a");
        assert_eq!(shown(&settings, MediaKind::Image, "deleted").id, "b");
        assert_eq!(shown(&settings, MediaKind::Video, "b").id, "video");
        settings.image = Default::default();
        assert_eq!(shown(&settings, MediaKind::Image, "deleted").id, "a");
        settings.profiles.retain(|row| row.kind == MediaKind::Video);
        assert!(shown(&settings, MediaKind::Image, "video").id.is_empty());
    }
    #[test]
    fn media_forms_keep_secrets_separate_and_validate_duration() {
        let mut config = MediaConfiguration::default();
        config.model = "custom-image-model".into();
        config.image.provider = "gemini".into();
        config.image.resolution = "2K".into();
        let mut fields = values(MediaKind::Image, &config);
        fields[KEY] = " entered-secret ".into();
        let (same, key) = typed(MediaKind::Image, config.clone(), fields).unwrap();
        assert_eq!(same, config);
        assert_eq!(key.as_deref(), Some("entered-secret"));
        assert!(
            !serde_json::to_string(&same)
                .unwrap()
                .contains("entered-secret")
        );
        assert!(
            typed(
                MediaKind::Image,
                config.clone(),
                values(MediaKind::Image, &config)
            )
            .unwrap()
            .1
            .is_none()
        );
        let mut fields = values(MediaKind::Video, &config);
        fields[DURATION] = "2.5".into();
        assert!(typed(MediaKind::Video, config, fields).is_err());
    }
}
