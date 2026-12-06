//! The first-run guide: a dialog over the first screen that says what Wisp
//! is, sets up a model with one key (DeepSeek, Kimi or GLM), and offers to
//! install Python.
//! Finishing it or putting it away (Escape) marks it done for good, in this
//! desktop and the WebView one.
use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_server::desktop::ModelSource;

use super::{
    Workspace,
    shell::{error_banner, glyph},
    surfaces::{self, DialogWidth},
};
use crate::{backend::receive, layers::Layer, onboarding, settings, toolchain};

impl Workspace {
    /// Loads the models, and shows the guide on a first run. Settings,
    /// Models opens by itself when no model is set only when the guide
    /// does not show: the guide has its own model step, and the page
    /// behind it had its fields covered by the guide.
    pub(super) fn check_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self.backend.onboarding_done();
        cx.spawn_in(window, async move |this, cx| {
            let done = receive(reply).await.unwrap_or(true);
            let _ = this.update_in(cx, |this, window, cx| {
                this.load_model_settings(done, window, cx);
                if !done {
                    this.onboarding_step = 0;
                    this.onboarding_error = None;
                    this.layers.open(Layer::Onboarding);
                    cx.notify();
                } else {
                    // Bringing 1.x data over is offered once the guide is
                    // out of the way.
                    this.offer_webview_import(cx);
                }
            });
        })
        .detach();
    }

    /// Shows the guide again from its first step, as the WebView's Setup
    /// command does.
    pub(super) fn open_onboarding(&mut self, cx: &mut Context<Self>) {
        self.onboarding_step = 0;
        self.onboarding_error = None;
        self.layers.open(Layer::Onboarding);
        cx.notify();
    }

    /// Whether the model step can save a key: not while models come from
    /// the environment.
    fn onboarding_model_settable(&self) -> bool {
        self.settings.current().is_none_or(|current| {
            current.source != ModelSource::Environment && current.magpie.is_none()
        })
    }

    /// Whether Magpie supplies the model, so the guide's model step has
    /// nothing to ask.
    fn onboarding_magpie(&self) -> bool {
        self.settings
            .current()
            .is_some_and(|current| current.magpie.is_some())
    }

    /// Closes the guide and remembers it was seen.
    pub(super) fn finish_onboarding(&mut self, cx: &mut Context<Self>) {
        self.layers.close(Layer::Onboarding);
        self.onboarding_error = None;
        let reply = self.backend.finish_onboarding();
        cx.background_spawn(async move {
            let _ = receive(reply).await;
        })
        .detach();
        // Escape has already taken the guide off the stack; either way the
        // offer to bring 1.x data over follows it, at most once.
        self.offer_webview_import(cx);
        cx.notify();
    }

    fn onboarding_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.onboarding_step;
        if step + 1 >= onboarding::STEPS {
            self.finish_onboarding(cx);
            return;
        }
        let key = self.onboarding_key.read(cx).value().trim().to_owned();
        if step == onboarding::MODEL && !key.is_empty() && self.onboarding_model_settable() {
            if self.onboarding_saving {
                return;
            }
            self.onboarding_saving = true;
            self.onboarding_error = None;
            let provider = self.onboarding_provider;
            let backend = self.backend.clone();
            let reply = match onboarding::model_input(provider, &key) {
                None => backend.set_up_deepseek(key),
                Some(input) => backend.save_model_profile(input),
            };
            cx.spawn_in(window, async move |this, cx| {
                let mut result = receive(reply).await;
                // The model the key set up becomes the default, as
                // DeepSeek's does, even when other models were saved before.
                if let Ok(saved) = &result
                    && !onboarding::is_deepseek(provider)
                    && let Some(id) = onboarding::saved_model(saved, provider)
                {
                    result = receive(backend.set_default_model(id)).await;
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    this.onboarding_saving = false;
                    match result {
                        Ok(_) => {
                            this.onboarding_key
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.onboarding_step += 1;
                            this.load_model_settings(false, window, cx);
                            this.load_local_tools(window, cx);
                        }
                        Err(error) => this.onboarding_error = Some(error),
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        self.onboarding_error = None;
        self.onboarding_step = step + 1;
        if self.onboarding_step + 1 == onboarding::STEPS {
            self.load_local_tools(window, cx);
        }
        if self.onboarding_step == onboarding::MODEL && self.onboarding_model_settable() {
            self.onboarding_key
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn onboarding_body(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let text = |body: &'static str| div().text_sm().text_color(muted).child(body);
        match self.onboarding_step {
            0 => div().v_flex().gap_2().child(text(tr(
                "A research assistant on your own computer: plan experiments, analyse data \
                 in Python and R, search the literature and biological databases, and keep \
                 every result with the run and the conversation that made it.",
            ))),
            1 => div().v_flex().gap_2().children([
                text(tr(
                    "Each project is a folder. Conversations read and write its files, run \
                     code here or on an SSH host, and record what they made.",
                )),
                text(tr(
                    "Skills, connectors to literature and biology databases, and MCP servers \
                     widen what the model can do; you approve what changes things.",
                )),
                text(tr(
                    "Papers keep each figure with the results and runs behind it; the research \
                     journey keeps what happened day by day.",
                )),
            ]),
            onboarding::MODEL if self.onboarding_magpie() => div().v_flex().gap_2().child(text(
                tr("Magpie is connected and chooses the model; nothing to do here."),
            )),
            onboarding::MODEL if !self.onboarding_model_settable() => {
                div().v_flex().gap_2().child(text(tr(
                    "A model is set by the WISP_* variables this app was started with; nothing \
                     to do here.",
                )))
            }
            onboarding::MODEL => {
                let chosen = self.onboarding_provider;
                let providers = surfaces::segmented(
                    onboarding::PROVIDERS
                        .iter()
                        .enumerate()
                        .map(|(index, (name, _))| {
                            surfaces::plain_segment(
                                SharedString::from(format!("onboarding-provider-{index}")),
                                *name,
                                index == chosen,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.onboarding_provider = index;
                                this.onboarding_error = None;
                                this.onboarding_key
                                    .update(cx, |input, cx| input.focus(window, cx));
                                cx.notify();
                            }))
                            .into_any_element()
                        })
                        .collect::<Vec<_>>(),
                    cx,
                );
                let keys = onboarding::PROVIDERS
                    .get(chosen)
                    .map_or(onboarding::DEEPSEEK_KEYS, |(_, keys)| keys);
                let name = onboarding::PROVIDERS
                    .get(chosen)
                    .map_or("", |(name, _)| name);
                div()
                    .v_flex()
                    .gap_2()
                    .child(div().h_flex().child(providers))
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(onboarding::provider_note(chosen)),
                    )
                    .child(
                        div().h_flex().gap_2().child(
                            Button::new("onboarding-get-key")
                                .icon(glyph("external-link"))
                                .label(crate::i18n::fill(tr("Open the {} console"), &[&name]))
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(keys))),
                        ),
                    )
                    .child(super::surfaces::input(&self.onboarding_key, cx).small())
                    .child(
                        div().h_flex().child(
                            Button::new("onboarding-other-models")
                                .label(tr("Another provider: Settings, Models"))
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.finish_onboarding(cx);
                                    this.open_settings(window, cx);
                                    this.show_settings_section(
                                        settings::Section::Models,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    )
            }
            _ => {
                let mut tools = div()
                    .v_flex()
                    .gap_2()
                    .child(text(tr(
                        "Wisp can install Python (with uv), R and Node.js into its own folder, \
                     without administrator rights. Python is enough to start.",
                    )))
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().text_sm().child(self.tool_discovery.line()))
                            .child(
                                Button::new("onboarding-recheck-tools")
                                    .label(tr("Recheck"))
                                    .small()
                                    .disabled(
                                        self.tool_discovery.loading
                                            || self.toolchain_watch.starting
                                            || self
                                                .toolchain
                                                .as_ref()
                                                .is_some_and(toolchain::running),
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.load_local_tools(window, cx)
                                    })),
                            ),
                    );
                match &self.toolchain {
                    Some(status) if toolchain::running(status) => {
                        tools =
                            tools.child(div().text_sm().child(toolchain::progress_line(status)));
                    }
                    Some(status) => {
                        tools =
                            tools.child(div().text_sm().child(toolchain::installed_line(status)));
                        if let Some((said, _)) = toolchain::outcome(status) {
                            tools = tools.child(div().text_xs().text_color(muted).child(said));
                        }
                        let offer =
                            toolchain::python_offer(&self.tool_discovery, self.toolchain.as_ref());
                        if offer == Some(toolchain::PythonOffer::SystemOnly) {
                            // A Python is found, but it is not one an analysis
                            // can count on; say so rather than "ready".
                            tools = tools.child(div().text_sm().child(tr(
                                "The Python found on this computer may lack the analysis \
                                 packages, and adding them can need administrator rights. \
                                 Wisp's own Python 3.12 comes with pandas, SciPy and \
                                 matplotlib, in its own folder.",
                            )));
                        }
                        if let Some(offer) = offer {
                            let label = match offer {
                                toolchain::PythonOffer::Missing => tr("Install Python (with uv)"),
                                toolchain::PythonOffer::SystemOnly => tr("Install Wisp's Python"),
                            };
                            tools = tools.child(
                                div().h_flex().child(
                                    Button::new("onboarding-install-python")
                                        .icon(glyph("download"))
                                        .label(label)
                                        .small()
                                        .disabled(self.toolchain_watch.starting)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.install_tools(vec!["python".into()], window, cx);
                                        })),
                                ),
                            );
                        }
                    }
                    None => {}
                }
                tools.child(text(tr(
                    "R, Node.js and the progress of an install are in Settings, Environments.",
                )))
            }
        }
    }

    pub(super) fn render_onboarding(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let step = self.onboarding_step;
        let primary = cx.theme().primary;
        let border = cx.theme().border;
        let key_typed = !self.onboarding_key.read(cx).value().trim().is_empty();
        let mut dots = div().h_flex().gap_1().justify_center();
        for index in 0..onboarding::STEPS {
            dots = dots.child(div().size(px(6.)).rounded_full().bg(if index == step {
                primary
            } else {
                border
            }));
        }
        // Put away with Escape or by finishing; a click beside it does
        // nothing, so a stray one does not lose the guide.
        let mut card = surfaces::dialog("onboarding", DialogWidth::Narrow, onboarding::title(step))
            .gap_3()
            .child(self.onboarding_body(cx))
            .aside(dots);
        if let Some(error) = &self.onboarding_error {
            card = card.child(error_banner(error, cx));
        }
        if step > 0 {
            card = card.action(
                Button::new("onboarding-back")
                    .label(tr("Back"))
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.onboarding_step = this.onboarding_step.saturating_sub(1);
                        this.onboarding_error = None;
                        cx.notify();
                    })),
            );
        }
        card.action(
            Button::new("onboarding-next")
                .label(onboarding::next_label(
                    step,
                    key_typed,
                    self.onboarding_model_settable(),
                ))
                .small()
                .primary()
                .disabled(self.onboarding_saving)
                .on_click(cx.listener(|this, _, window, cx| this.onboarding_next(window, cx))),
        )
    }
}
