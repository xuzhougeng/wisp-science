//! The pet: a small view of its own in the corner of the conversation,
//! so its animation redraws only itself; and its page in Settings.
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::i18n::tr;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_server::desktop::{Pet, PetLook};

use super::{Workspace, settings_sections::explained_setting, surfaces::switch};
use crate::{
    backend::{Reply, receive},
    pet::{self, Activity, CELL, COLUMNS, Player, ROWS},
};

/// The animated pet. It asks the workspace what the conversation is
/// doing on every frame, so nothing has to tell it.
pub(super) struct PetView {
    look: Option<PetLook>,
    image_cache: Entity<RetainAllImageCache>,
    player: Player,
    workspace: WeakEntity<Workspace>,
    /// The frame clock; kept only while a pet is shown.
    clock: Option<Task<()>>,
    origin: Instant,
    motion: pet::Motion,
    frame: (u32, u32),
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl PetView {
    pub(super) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            look: None,
            image_cache: RetainAllImageCache::new(cx),
            player: Player::default(),
            workspace,
            clock: None,
            origin: Instant::now(),
            motion: pet::Motion::default(),
            frame: (0, 0),
            bounds: Rc::new(Cell::new(None)),
        }
    }

    /// Shows `look`, or nothing; the clock runs only while there is a pet.
    pub(super) fn show(
        &mut self,
        look: Option<PetLook>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if pet::sheet_changed(self.look.as_ref(), look.as_ref()) {
            self.image_cache
                .update(cx, |cache, cx| cache.clear(window, cx));
        }
        if look.is_none() {
            self.clock = None;
        } else if self.clock.is_none() {
            self.clock = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(pet::FRAME_MS))
                        .await;
                    let alive = this.update_in(cx, |this, window, cx| {
                        let Some(look) = &this.look else {
                            return;
                        };
                        let now = this
                            .workspace
                            .read_with(cx, |workspace, _| workspace.pet_activity())
                            .unwrap_or_default();
                        this.player.observe(now);
                        let before = (this.frame, this.motion.x);
                        this.player.tick(&look.frames);
                        let pointer = this.bounds.get().map(|bounds| {
                            let pointer = crate::desktop_pet::pointer(window) - bounds.center();
                            (f32::from(pointer.x), f32::from(pointer.y))
                        });
                        let width = f32::from(window.viewport_size().width);
                        let limit = (width * 0.32).min((width - CELL.0 - 32.).max(0.));
                        this.frame = this
                            .motion
                            .frame(
                                this.origin.elapsed().as_millis() as u64,
                                this.player.mood(),
                                crate::desktop_pet::reduced_motion(cx),
                                limit,
                                pointer,
                                &look.frames,
                            )
                            .unwrap_or_else(|| this.player.cell());
                        if before != (this.frame, this.motion.x) {
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }));
        }
        self.look = look;
        cx.notify();
    }
}

impl Render for PetView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(look) = &self.look else {
            return div().into_any_element();
        };
        let (left, top) = pet::offset(self.frame);
        let bounds = self.bounds.clone();
        let name = look.name.clone();
        let doing = tr(self.player.mood().label());
        div()
            .id("pet")
            .relative()
            .left(px(self.motion.x))
            .w(px(CELL.0))
            .h(px(CELL.1))
            .overflow_hidden()
            .cursor_pointer()
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(format!("{name}: {doing}")).build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.player.poke();
                cx.notify();
            }))
            .child(
                canvas(
                    move |area, _, _| {
                        bounds.set(Some(area));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                // The whole sheet, moved so that one frame shows.
                img(look.sheet.clone())
                    .image_cache(&self.image_cache)
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(CELL.0 * COLUMNS as f32))
                    .h(px(CELL.1 * ROWS as f32)),
            )
            .into_any_element()
    }
}

impl Workspace {
    /// What the conversation on screen is doing, for the pet.
    pub(super) fn pet_activity(&self) -> Activity {
        let snapshot = self.state.snapshot.as_ref();
        // Only a turn is work: waiting for the host to create, rename or
        // rewind something is not, and would end in a jump.
        let running = snapshot.is_some_and(|s| s.running);
        Activity {
            running,
            waiting: snapshot.is_some_and(|s| {
                !s.approvals.is_empty()
                    || crate::controls::pending_acp_question(&s.items, s.running).is_some()
            }),
            reviewing: self.status.as_ref().is_some_and(|status| {
                matches!(
                    status.review,
                    Some(wisp_server::desktop::ReviewOutcome::Reading)
                )
            }),
            failed: self.error.is_some(),
        }
    }

    pub(super) fn load_pet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::desktop_pet::watch(self.backend.clone(), cx);
        let Some(ticket) = self.general_loads.begin("pet") else {
            return;
        };
        let Some(epoch) = crate::desktop_pet::begin_read(cx) else {
            if let Some(kept) = crate::desktop_pet::cached(cx) {
                self.apply_pet(kept, None, window, cx);
            }
            return;
        };
        let reply = self.backend.pet();
        self.receive_pet(reply, None, Some(ticket), epoch, window, cx);
    }

    /// Takes the host's answer about the pet: shows it, and writes its
    /// folder into the field unless the user is typing another.
    fn receive_pet(
        &mut self,
        reply: Reply<Pet>,
        saved: Option<String>,
        ticket: Option<u64>,
        epoch: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let backend = self.backend.clone();
        let handle = window.window_handle();
        // Application-scoped completion: closing the initiating workspace must
        // not leave the shared save admission pending or drop other windows' update.
        cx.spawn(async move |this, cx| {
            let result = receive(reply).await;
            let _ = cx.update(|cx| {
                let current = crate::desktop_pet::accept(epoch, saved.is_some(), cx);
                let show_error = if current {
                    result
                        .as_ref()
                        .ok()
                        .and_then(|kept| crate::desktop_pet::publish(backend, kept, cx).err())
                        .map(|error| {
                            crate::i18n::fill(
                                tr("Could not show desktop pet: {}"),
                                &[&error.to_string()],
                            )
                        })
                } else {
                    None
                };
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if saved.is_some() {
                            this.general_loads.saved("pet");
                        }
                        if !current
                            || (saved.is_none() && !this.general_loads.current("pet", ticket))
                        {
                            return;
                        }
                        match result {
                            Ok(kept) => this.apply_pet(kept, saved.as_deref(), window, cx),
                            Err(error) => this.settings_error = Some(error),
                        }
                        if show_error.is_some() {
                            this.settings_error = show_error;
                        }
                        cx.notify();
                    });
                });
            });
        })
        .detach();
    }

    pub(crate) fn apply_pet(
        &mut self,
        kept: Pet,
        saved: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pet_view
            .update(cx, |view, cx| view.show(kept.look.clone(), window, cx));
        let typed = self.pet_folder.read(cx).value().to_string();
        let before = self.pet.as_ref().map(|pet| pet.directory.as_str());
        if pet::replace_folder(&typed, before, saved) {
            self.pet_folder.update(cx, |input, cx| {
                input.set_value(kept.directory.clone(), window, cx)
            });
        }
        self.pet = Some(kept);
        cx.notify();
    }

    fn save_pet(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.general_loads.is_saving("pet") {
            return;
        }
        let Some(epoch) = crate::desktop_pet::begin_save(cx) else {
            return;
        };
        self.settings_error = None;
        let directory = self.pet_folder.read(cx).value().to_string();
        self.general_loads.saving("pet");
        let reply = self.backend.set_pet(enabled, directory.clone());
        self.receive_pet(reply, Some(directory), None, epoch, window, cx);
        cx.notify();
    }

    fn choose_pet_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(picked))) = picker.await else {
                return;
            };
            let Some(folder) = picked.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let folder = folder.to_string_lossy().into_owned();
                this.pet_folder
                    .update(cx, |input, cx| input.set_value(folder, window, cx));
                // Choosing a folder keeps it; the pet stays as it was.
                let enabled = this.pet.as_ref().is_some_and(|pet| pet.enabled);
                this.save_pet(enabled, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn render_pet_settings(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let page = self.settings_page(cx);
        let Some(kept) = &self.pet else {
            return page.child(div().text_sm().text_color(muted).child(tr("Loading…")));
        };
        let enabled = kept.enabled;
        let typed = self.pet_folder.read(cx).value().to_string();
        let about = match (&kept.look, &kept.problem) {
            (Some(look), _) if look.description.is_empty() => look.name.clone(),
            (Some(look), _) => format!("{} — {}", look.name, look.description),
            (None, Some(problem)) => problem.clone(),
            (None, None) => tr("No pet configured").to_owned(),
        };
        let mut folder = div()
            .h_flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(260.))
                    .child(super::surfaces::input(&self.pet_folder, cx).small()),
            )
            .child(
                super::surfaces::outlined_action("pet-choose", "folder", tr("Choose…"), cx)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.choose_pet_folder(window, cx)),
                    ),
            );
        if !pet::unchanged(&typed, &kept.directory) {
            folder = folder.child(
                Button::new("pet-save")
                    .icon(super::shell::glyph("save"))
                    .label(tr("Save"))
                    .small()
                    .primary()
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.save_pet(enabled, window, cx)),
                    ),
            );
        }
        page.child(
            div()
                .pb_2()
                .text_xs()
                .text_color(if kept.problem.is_some() {
                    cx.theme().danger
                } else {
                    muted
                })
                .child(about),
        )
        .child(explained_setting(
            tr("Show pet"),
            "",
            tr(
                "An animated companion that walks and looks toward the pointer when idle. On Windows, a separate desktop pet follows all projects and background runs; drag it to move it or click when it needs you to open that conversation.",
            ),
            switch("pet-enabled", enabled, tr("Show pet")).disabled(crate::desktop_pet::saving(cx)).on_change(
                cx.listener(move |this, _, window, cx| this.save_pet(!enabled, window, cx)),
            ),
            cx,
        ))
        .child(explained_setting(
            tr("Pet folder"),
            "",
            tr(
                "A folder holding pet.json and a sprite sheet (Codex-compatible, version 2). \
                 Nothing is read from it until the pet is turned on.",
            ),
            folder,
            cx,
        ))
    }
}
