//! Windows' independent desktop companion, rendered entirely by GPUI. Other
//! platforms keep the in-conversation companion, as the legacy desktop does.
use gpui::{App, Global, Point, Task, Window};
use std::time::Duration;
use wisp_server::desktop::Pet;

#[derive(Default)]
struct Configuration {
    epoch: crate::pet::ConfigEpoch,
    current: Option<Pet>,
    _reload: Option<Task<()>>,
    #[cfg(target_os = "linux")]
    motion: MotionPreference,
}
impl Global for Configuration {}
fn configuration(cx: &mut App) -> &mut Configuration {
    if !cx.has_global::<Configuration>() {
        cx.set_global(Configuration::default());
    }
    cx.global_mut::<Configuration>()
}
pub fn begin_read(cx: &mut App) -> Option<u64> {
    configuration(cx).epoch.read()
}
pub fn begin_save(cx: &mut App) -> Option<u64> {
    let ticket = configuration(cx).epoch.save();
    if ticket.is_some() {
        cx.refresh_windows();
    }
    ticket
}
pub fn accept(ticket: u64, saving: bool, cx: &mut App) -> bool {
    let accepted = configuration(cx).epoch.accept(ticket, saving);
    if accepted && saving {
        cx.refresh_windows();
    }
    accepted
}
pub fn saving(cx: &App) -> bool {
    cx.try_global::<Configuration>()
        .is_some_and(|state| state.epoch.pending)
}
pub fn cached(cx: &App) -> Option<Pet> {
    cx.try_global::<Configuration>()
        .and_then(|state| state.current.clone())
}
pub fn imported(cx: &mut App) {
    configuration(cx).epoch.imported();
}

/// A successful read/save updates the shared floating window and every corner
/// companion after the originating workspace's current update has completed.
pub fn publish(backend: crate::backend::Backend, pet: &Pet, cx: &mut App) -> anyhow::Result<()> {
    let changed = configuration(cx).current.as_ref() != Some(pet);
    configuration(cx).current = Some(pet.clone());
    let result = sync(backend, pet, cx);
    if changed {
        let pet = pet.clone();
        cx.defer(move |cx| {
            // A newer save/poll can publish before this deferred broadcast.
            if configuration(cx).current.as_ref() != Some(&pet) {
                return;
            }
            for handle in cx.windows() {
                let Some(root) = handle.downcast::<gpui_component::Root>() else {
                    continue;
                };
                let Ok(view) = root.read_with(cx, |root, _| root.view().clone()) else {
                    continue;
                };
                let Ok(workspace) = view.downcast::<crate::workspace::Workspace>() else {
                    continue;
                };
                let pet = pet.clone();
                let _ = handle.update(cx, |_, window, cx| {
                    workspace.update(cx, |workspace, cx| {
                        workspace.apply_pet(pet, None, window, cx)
                    });
                });
            }
        });
    }
    result
}

fn sync(backend: crate::backend::Backend, pet: &Pet, cx: &mut App) -> anyhow::Result<()> {
    #[cfg(windows)]
    return native::sync(backend, pet, cx);
    #[cfg(not(windows))]
    {
        let _ = (backend, pet, cx);
        Ok(())
    }
}

pub fn pointer(window: &Window) -> Point<gpui::Pixels> {
    #[cfg(windows)]
    if let Some(point) = native::pointer(window) {
        return point;
    }
    window.mouse_position()
}

/// One application-scoped poller: opening more project windows does not multiply
/// image IO, and a disabled or temporarily broken package can recover in place.
pub fn watch(backend: crate::backend::Backend, cx: &mut App) {
    if configuration(cx)._reload.is_some() {
        return;
    }
    let reload = cx.spawn(async move |cx| {
        let mut first = true;
        loop {
            if first {
                first = false;
            } else {
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
            #[cfg(target_os = "linux")]
            {
                let motion = crate::backend::receive(backend.pet_motion())
                    .await
                    .ok()
                    .flatten();
                if cx
                    .update(|cx| configuration(cx).motion.update(motion))
                    .is_err()
                {
                    break;
                }
            }
            let Ok(ticket) = cx.update(begin_read) else {
                break;
            };
            let Some(ticket) = ticket else { continue };
            let result = crate::backend::receive(backend.pet()).await;
            if cx
                .update(|cx| {
                    if !accept(ticket, false, cx) {
                        return;
                    }
                    if let Ok(pet) = result {
                        if configuration(cx).current.as_ref() != Some(&pet) {
                            if let Err(error) = publish(backend.clone(), &pet, cx) {
                                eprintln!("Could not refresh desktop pet: {error}");
                            }
                        }
                    }
                    // Transient store failures keep the last good configuration.
                })
                .is_err()
            {
                break;
            }
        }
    });
    configuration(cx)._reload = Some(reload);
}

pub fn reduced_motion(_cx: &App) -> bool {
    #[cfg(windows)]
    return native::reduced_motion();
    #[cfg(target_os = "macos")]
    return objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(target_os = "linux")]
    return _cx
        .try_global::<Configuration>()
        .is_some_and(|state| state.motion.reduced);
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    false
}

#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct MotionPreference {
    reduced: bool,
}
#[cfg(any(target_os = "linux", test))]
impl MotionPreference {
    fn update(&mut self, observed: Option<bool>) {
        // A timeout or portal restart must not re-enable motion after the user
        // asked to reduce it. An explicit 0/unknown enum value clears it.
        if let Some(reduced) = observed {
            self.reduced = reduced;
        }
    }
}

/// New portals expose the cross-desktop setting; older GNOME portals expose
/// their native switch. Only fall back when the standard key is unavailable.
#[cfg(any(target_os = "linux", test))]
async fn portal_motion(
    standard: impl std::future::Future<Output = Option<u32>>,
    gnome: impl std::future::Future<Output = Option<bool>>,
) -> Option<bool> {
    if let Some(value) = standard.await {
        return Some(value == 1);
    }
    gnome.await.map(|enabled| !enabled)
}

#[cfg(target_os = "linux")]
pub async fn query_motion() -> Option<bool> {
    // The portal is optional. Bound a stalled D-Bus service and retry in the
    // next poll, entirely on the backend runtime, never on GPUI's UI thread.
    tokio::time::timeout(Duration::from_millis(750), async {
        let settings = ashpd::desktop::settings::Settings::new().await.ok()?;
        portal_motion(
            async {
                settings
                    .read::<u32>("org.freedesktop.appearance", "reduced-motion")
                    .await
                    .ok()
            },
            async {
                settings
                    .read::<bool>("org.gnome.desktop.interface", "enable-animations")
                    .await
                    .ok()
            },
        )
        .await
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod preference_tests {
    use super::*;

    #[tokio::test]
    async fn pet_motion_uses_standard_preference_before_legacy_and_handles_missing_portals() {
        for value in [0, 1, 2, u32::MAX] {
            let result = portal_motion(async { Some(value) }, async {
                panic!("legacy setting must not override a standard portal value")
            })
            .await;
            assert_eq!(result, Some(value == 1));
        }
        assert_eq!(
            portal_motion(async { None }, async { Some(false) }).await,
            Some(true)
        );
        assert_eq!(
            portal_motion(async { None }, async { Some(true) }).await,
            Some(false)
        );
        assert_eq!(portal_motion(async { None }, async { None }).await, None);
    }

    #[test]
    fn pet_motion_keeps_last_preference_through_service_failure_and_resumes_on_explicit_change() {
        let mut preference = MotionPreference::default();
        let mut motion = crate::pet::Motion::default();
        let frames = std::collections::BTreeMap::new();
        preference.update(Some(true));
        for observed in [None, None, Some(true)] {
            preference.update(observed);
            for (mood, row) in [
                (crate::pet::Mood::Idle, 0),
                (crate::pet::Mood::Running, 7),
                (crate::pet::Mood::Waiting, 6),
            ] {
                assert_eq!(
                    motion.frame(
                        20_000,
                        mood,
                        preference.reduced,
                        360.,
                        Some((80., 0.)),
                        &frames
                    ),
                    Some((row, 0))
                );
                assert_eq!(motion.x, 0.);
            }
        }
        preference.update(Some(false));
        assert!(!preference.reduced);
        assert_ne!(
            motion.frame(
                21_000,
                crate::pet::Mood::Idle,
                preference.reduced,
                360.,
                Some((80., 0.)),
                &frames
            ),
            Some((0, 0))
        );
    }
}

#[cfg(windows)]
mod native {
    use crate::{
        backend::{Backend, receive},
        i18n::{fill, tr},
        pet::{self, CELL, COLUMNS, DesktopActivity, Motion, Player, ROWS},
        workspace::Workspace,
    };
    use gpui::{prelude::*, *};
    use gpui_component::Root;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::time::{Duration, Instant};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        Graphics::Gdi::ScreenToClient,
        UI::{Input::KeyboardAndMouse::ReleaseCapture, WindowsAndMessaging::*},
    };
    use wisp_server::desktop::{Pet, PetLook};

    const WIDTH: f32 = 128.;
    const HEIGHT: f32 = 176.;

    #[derive(Default)]
    struct Desktop {
        window: Option<WindowHandle<DesktopPet>>,
    }
    impl Global for Desktop {}

    pub(super) fn sync(backend: Backend, pet: &Pet, cx: &mut App) -> anyhow::Result<()> {
        if !cx.has_global::<Desktop>() {
            cx.set_global(Desktop::default());
        }
        let old = cx.global::<Desktop>().window;
        let look = pet.enabled.then(|| pet.look.clone()).flatten();
        let Some(look) = look else {
            cx.global_mut::<Desktop>().window = None;
            if let Some(old) = old {
                let _ = old.update(cx, |_, window, _| window.remove_window());
            }
            return Ok(());
        };
        if let Some(old) = old {
            if old
                .update(cx, |view, window, cx| {
                    if crate::pet::sheet_changed(Some(&view.look), Some(&look)) {
                        view.image_cache
                            .update(cx, |cache, cx| cache.clear(window, cx));
                    }
                    view.look = look.clone();
                    cx.notify();
                })
                .is_ok()
            {
                return Ok(());
            }
            cx.global_mut::<Desktop>().window = None;
        }
        let bounds = cx
            .primary_display()
            .map(|d| d.bounds())
            .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(1024.), px(768.))));
        let origin = point(
            bounds.origin.x + (bounds.size.width - px(WIDTH + 24.)).max(px(0.)),
            bounds.origin.y + (bounds.size.height - px(HEIGHT + 90.)).max(px(0.)),
        );
        let handle = cx.open_window(
            options(Bounds::new(origin, size(px(WIDTH), px(HEIGHT)))),
            |window, cx| {
                window.set_window_title(tr("Wisp pet"));
                // This persistent companion is turned off in Settings, not a dialog.
                window.on_window_should_close(cx, |_, _| false);
                cx.new(|cx| DesktopPet::new(backend, look, window, cx))
            },
        )?;
        let shown = handle.update(cx, |_, window, _| show_without_activation(window))?;
        if let Err(error) = shown {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return Err(error);
        }
        cx.global_mut::<Desktop>().window = Some(handle);
        Ok(())
    }

    fn options(bounds: Bounds<Pixels>) -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            focus: false,
            show: false,
            is_resizable: false,
            is_minimizable: false,
            app_id: Some(crate::notify::APP_ID.into()),
            ..Default::default()
        }
    }

    fn hwnd(window: &Window) -> anyhow::Result<HWND> {
        let handle = HasWindowHandle::window_handle(window).map_err(|e| anyhow::anyhow!("{e}"))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            anyhow::bail!("Expected a Win32 window")
        };
        Ok(HWND(handle.hwnd.get() as *mut _))
    }

    fn show_without_activation(window: &Window) -> anyhow::Result<()> {
        let hwnd = hwnd(window)?;
        // GPUI's popup already has WS_EX_TOOLWINDOW (no taskbar entry). Add
        // no-activate and topmost before showing; creation itself stayed hidden.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        Ok(())
    }

    pub(super) fn pointer(window: &Window) -> Option<Point<Pixels>> {
        let hwnd = hwnd(window).ok()?;
        let mut at = POINT::default();
        unsafe {
            GetCursorPos(&mut at).ok()?;
            if !ScreenToClient(hwnd, &mut at).as_bool() {
                return None;
            }
        }
        Some(point(
            px(at.x as f32 / window.scale_factor()),
            px(at.y as f32 / window.scale_factor()),
        ))
    }

    pub(super) fn reduced_motion() -> bool {
        let mut animated = windows::core::BOOL(1);
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut animated as *mut windows::core::BOOL).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_ok() && !animated.as_bool()
    }

    fn drag(window: &Window) {
        if let Ok(hwnd) = hwnd(window) {
            unsafe {
                let _ = ReleaseCapture();
                SendMessageW(
                    hwnd,
                    WM_NCLBUTTONDOWN,
                    Some(WPARAM(HTCAPTION as usize)),
                    Some(LPARAM(0)),
                );
            }
        }
    }

    struct DesktopPet {
        backend: Backend,
        look: PetLook,
        image_cache: Entity<RetainAllImageCache>,
        player: Player,
        activity: DesktopActivity,
        motion: Motion,
        frame: (u32, u32),
        origin: Instant,
        pressed: Option<Point<Pixels>>,
        dragged: bool,
        opening: bool,
        _clock: Task<()>,
        _poll: Task<()>,
    }
    impl DesktopPet {
        fn new(
            backend: Backend,
            look: PetLook,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> Self {
            let poll_backend = backend.clone();
            let clock = cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(pet::FRAME_MS))
                        .await;
                    if this
                        .update_in(cx, |this, window, cx| {
                            this.player.tick(&this.look.frames);
                            let p = super::pointer(window);
                            this.frame = this
                                .motion
                                .frame(
                                    this.origin.elapsed().as_millis() as u64,
                                    this.player.mood(),
                                    super::reduced_motion(cx),
                                    0.,
                                    Some((
                                        f32::from(p.x) - WIDTH / 2.,
                                        f32::from(p.y) - (HEIGHT - 25. - CELL.1 / 2.),
                                    )),
                                    &this.look.frames,
                                )
                                .unwrap_or_else(|| this.player.cell());
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let poll = cx.spawn_in(window, async move |this, cx| {
                loop {
                    let result = receive(poll_backend.pet_activity()).await;
                    if this
                        .update(cx, |this, cx| {
                            if let Ok(snapshot) = result {
                                this.activity.observe(snapshot, &mut this.player);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                }
            });
            Self {
                backend,
                look,
                image_cache: RetainAllImageCache::new(cx),
                player: Player::default(),
                activity: DesktopActivity::default(),
                motion: Motion::default(),
                frame: (0, 0),
                origin: Instant::now(),
                pressed: None,
                dragged: false,
                opening: false,
                _clock: clock,
                _poll: poll,
            }
        }

        fn clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if std::mem::take(&mut self.dragged) || self.opening {
                return;
            }
            let Some(target) = self.activity.target.clone() else {
                self.player.poke();
                cx.notify();
                return;
            };
            self.opening = true;
            let backend = self.backend.clone();
            let reply = backend.pet_activity();
            cx.spawn_in(window, async move |this, cx| {
                let result = receive(reply).await;
                let _ = this.update(cx, |this, cx| {
                    this.opening = false;
                    if result.is_ok_and(|snapshot| {
                        snapshot
                            .sessions
                            .iter()
                            .any(|s| s.waiting && s.target.as_ref() == Some(&target))
                    }) {
                        open_target(backend, target, cx);
                    }
                });
            })
            .detach();
        }
    }

    fn open_target(backend: Backend, target: wisp_dto::native_pet::Target, cx: &mut App) {
        if crate::app_updates::frozen(cx) {
            return;
        }
        for handle in cx.windows() {
            let Some(root) = handle.downcast::<Root>() else {
                continue;
            };
            let Ok(view) = root.read_with(cx, |root, _| root.view().clone()) else {
                continue;
            };
            let Ok(workspace) = view.downcast::<Workspace>() else {
                continue;
            };
            if workspace.read(cx).shown_project().as_deref() == Some(target.project_id.as_str()) {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    workspace.update(cx, |workspace, cx| {
                        workspace.open_session(target.project_id, target.session_id, window, cx);
                        cx.notify();
                    });
                });
                return;
            }
        }
        crate::open_window_at(backend, target.project_id, target.session_id, cx);
    }

    impl Render for DesktopPet {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (left, top) = pet::offset(self.frame);
            let label = self
                .activity
                .run_title
                .as_deref()
                .filter(|_| self.player.mood() == pet::Mood::Running)
                .map(|title| fill(tr("Running: {}"), &[&title]))
                .unwrap_or_else(|| tr(self.player.mood().label()).into());
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .absolute()
                        .top(px(9.))
                        .left(px(4.))
                        .w(px(WIDTH - 8.))
                        .text_xs()
                        .text_color(rgb(0x34383e))
                        .bg(rgba(0xfcfaf6e6))
                        .rounded_md()
                        .px_1()
                        .py_1()
                        .overflow_hidden()
                        .child(label),
                )
                .child(
                    div()
                        .id("desktop-pet")
                        .absolute()
                        .left(px(16.))
                        .bottom(px(25.))
                        .w(px(CELL.0))
                        .h(px(CELL.1))
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _, _| {
                                this.pressed = Some(event.position);
                                this.dragged = false;
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, _| {
                            if event.dragging()
                                && this.pressed.is_some_and(|start| {
                                    (f32::from(event.position.x - start.x))
                                        .hypot(f32::from(event.position.y - start.y))
                                        > 4.
                                })
                            {
                                this.dragged = true;
                                this.pressed = None;
                                drag(window);
                            }
                        }))
                        .on_click(cx.listener(|this, _, window, cx| this.clicked(window, cx)))
                        .child(
                            img(self.look.sheet.clone())
                                .image_cache(&self.image_cache)
                                .absolute()
                                .left(px(left))
                                .top(px(top))
                                .w(px(CELL.0 * COLUMNS as f32))
                                .h(px(CELL.1 * ROWS as f32)),
                        ),
                )
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn desktop_pet_window_is_hidden_until_native_no_activate_setup_and_has_no_chrome() {
            let options = super::options(gpui::Bounds::new(
                gpui::point(gpui::px(0.), gpui::px(0.)),
                gpui::size(gpui::px(128.), gpui::px(176.)),
            ));
            assert!(
                !options.focus && !options.show && !options.is_resizable && !options.is_minimizable
            );
            assert!(options.titlebar.is_none());
            assert_eq!(options.kind, gpui::WindowKind::PopUp);
            assert_eq!(
                options.window_background,
                gpui::WindowBackgroundAppearance::Transparent
            );
        }
    }
}
