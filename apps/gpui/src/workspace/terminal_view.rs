//! The terminal dock at the foot of the conversation, after the WebView's
//! terminal panel (xterm.js over the host's PTY): the open project's
//! terminals as tabs, on this computer or a saved SSH host, each drawn from
//! its screen and typed into while it has focus, through the system's input
//! method as xterm.js's hidden text field is. Part of the screen is
//! selected with the mouse and copied. Hiding the dock keeps them running;
//! closing a tab stops its terminal.
use std::{cell::Cell, collections::HashMap, ops::Range, rc::Rc};

use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use wisp_dto::native_conversations::TerminalInfo;

use super::{
    Workspace,
    shell::{glyph, icon_button},
    surfaces,
};
use crate::{
    backend::receive,
    i18n::tr,
    layers::Layer,
    notify::System,
    terminal_screen::{self, Composition, Pointer, Screen},
};

/// The type size and line height terminals are drawn at.
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 17.;
/// How tall the dock is, its tabs included.
const DOCK_HEIGHT: f32 = 300.;
/// The screen's padding: where its first cell is drawn.
const PAD_X: f32 = 8.;
const PAD_Y: f32 = 4.;

pub(super) struct TerminalTab {
    info: TerminalInfo,
    screen: Screen,
}

pub(super) struct TerminalDock {
    tabs: Vec<TerminalTab>,
    active: usize,
    pub(super) open: bool,
    /// Whose terminals the tabs are.
    project: Option<String>,
    pub(super) focus: FocusHandle,
    /// The width of one character cell, as measured in the terminal font.
    cell: Rc<Cell<f32>>,
    /// Rows and columns the screens are, so a resize is asked for once.
    size: Rc<Cell<(u16, u16)>>,
    polls: HashMap<String, Task<()>>,
    /// Keys typed and not yet written, by terminal, and whether a write is
    /// under way: one at a time, so they arrive in order.
    typed: HashMap<String, (Vec<u8>, bool)>,
    /// Where the screen's first cell is, in the window, as last drawn.
    origin: Rc<Cell<Point<Pixels>>>,
    /// A selection is being dragged with the mouse.
    selecting: Rc<Cell<bool>>,
    drag_scroll: Option<Task<()>>,
    reported_button: Option<(String, MouseButton)>,
    menu_position: Point<Pixels>,
    alt_press: Option<(Point<Pixels>, std::time::Instant)>,
    /// What the system's input method is composing.
    composition: Composition,
}

impl TerminalDock {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            open: false,
            project: None,
            focus: cx.focus_handle(),
            cell: Rc::new(Cell::new(FONT_SIZE * 0.6)),
            size: Rc::new(Cell::new((16, 100))),
            polls: HashMap::new(),
            typed: HashMap::new(),
            origin: Rc::new(Cell::new(Point::default())),
            selecting: Rc::new(Cell::new(false)),
            drag_scroll: None,
            reported_button: None,
            menu_position: Point::default(),
            alt_press: None,
            composition: Composition::default(),
        }
    }

    fn tab_mut(&mut self, id: &str) -> Option<&mut TerminalTab> {
        self.tabs.iter_mut().find(|tab| tab.info.id == id)
    }
}

impl Workspace {
    /// Shows or hides the dock. Shown with no terminal of the open project,
    /// it takes up the ones the host keeps, or opens one here.
    pub(super) fn toggle_terminal_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal.open {
            self.terminal.open = false;
            self.layers.close(Layer::TerminalHosts);
            self.layers.close(Layer::TerminalMenu);
            self.terminal.reported_button = None;
            cx.notify();
            return;
        }
        self.terminal.open = true;
        self.show_project_terminals(true, window, cx);
        cx.notify();
    }

    /// The open project's terminals in the dock, as the host keeps them;
    /// with `or_open`, a new one when it keeps none.
    fn show_project_terminals(
        &mut self,
        or_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.state.project.clone() else {
            return;
        };
        if self.terminal.project.as_ref() == Some(&project) && !self.terminal.tabs.is_empty() {
            return;
        }
        self.terminal.project = Some(project.clone());
        self.terminal.tabs.clear();
        self.terminal.polls.clear();
        self.terminal.typed.clear();
        let reply = self.backend.terminals(project.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.terminal.project.as_ref() != Some(&project) {
                    return;
                }
                match result {
                    Ok(open) if open.is_empty() && or_open => {
                        this.open_terminal_in(None, None, window, cx)
                    }
                    Ok(open) => {
                        let (rows, cols) = this.terminal.size.get();
                        for info in open {
                            let id = info.id.clone();
                            this.terminal.tabs.push(TerminalTab {
                                info,
                                screen: Screen::new(rows, cols),
                            });
                            this.poll_terminal(project.clone(), id, window, cx);
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a terminal in the dock: this computer's shell (in `folder` of
    /// the project, when given), or one on an environment such as
    /// `ssh:alias` (in `folder` there).
    pub(super) fn open_terminal_in(
        &mut self,
        context: Option<String>,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self
            .state
            .project
            .clone()
            .or_else(|| self.projects.first().map(|project| project.id.clone()))
        else {
            self.error = Some(tr("Open a project to open a terminal in it.").into());
            cx.notify();
            return;
        };
        self.layers.close(Layer::TerminalHosts);
        self.terminal.open = true;
        if self.terminal.project.as_ref() != Some(&project) {
            self.terminal.project = Some(project.clone());
            self.terminal.tabs.clear();
            self.terminal.polls.clear();
            self.terminal.typed.clear();
        }
        let reply = self.backend.open_terminal(project.clone(), context, folder);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(info) => {
                        let id = info.id.clone();
                        let (rows, cols) = this.terminal.size.get();
                        this.terminal.tabs.push(TerminalTab {
                            info,
                            screen: Screen::new(rows, cols),
                        });
                        this.terminal.active = this.terminal.tabs.len() - 1;
                        // The host starts it at its own size.
                        let resize =
                            this.backend
                                .resize_terminal(project.clone(), id.clone(), rows, cols);
                        cx.background_executor()
                            .spawn(async move {
                                let _ = receive(resize).await;
                            })
                            .detach();
                        this.poll_terminal(project.clone(), id, window, cx);
                        this.terminal.focus.focus(window);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Reads a terminal's output as it comes, until it ends or its tab is
    /// closed.
    fn poll_terminal(
        &mut self,
        project: String,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let watched = id.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(Some((reply, _))) = this.update(cx, |this, _| {
                    let cursor = this.terminal.tab_mut(&id)?.screen.cursor;
                    Some((
                        this.backend
                            .read_terminal(project.clone(), id.clone(), cursor),
                        (),
                    ))
                }) else {
                    break;
                };
                let result = receive(reply).await;
                let keep = this
                    .update(cx, |this, cx| {
                        let Some(tab) = this.terminal.tab_mut(&id) else {
                            return false;
                        };
                        let going = match result {
                            Ok(output) => {
                                tab.screen.apply(&output);
                                output.exit_code.is_none()
                            }
                            Err(_) => false,
                        };
                        tab.info.running = going;
                        cx.notify();
                        going
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        self.terminal.polls.insert(watched, task);
    }

    /// Sends `bytes` to the active terminal, after anything typed before.
    fn type_into_terminal(&mut self, bytes: Vec<u8>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.terminal.tabs.get_mut(self.terminal.active) {
            tab.screen.follow();
            tab.screen.clear_selection();
        }
        self.send_terminal_bytes(bytes, window, cx);
    }

    fn send_terminal_bytes(&mut self, bytes: Vec<u8>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(tab)) = (
            self.terminal.project.clone(),
            self.terminal.tabs.get_mut(self.terminal.active),
        ) else {
            return;
        };
        if !tab.info.running || bytes.is_empty() {
            return;
        }
        let id = tab.info.id.clone();
        self.terminal
            .typed
            .entry(id.clone())
            .or_default()
            .0
            .extend(bytes);
        self.flush_typed(project, id, window, cx);
    }

    fn flush_typed(
        &mut self,
        project: String,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((waiting, writing)) = self.terminal.typed.get_mut(&id) else {
            return;
        };
        if *writing || waiting.is_empty() {
            return;
        }
        *writing = true;
        let bytes = std::mem::take(waiting);
        let reply = self
            .backend
            .write_terminal(project.clone(), id.clone(), bytes);
        cx.spawn_in(window, async move |this, cx| {
            let result = receive(reply).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some((_, writing)) = this.terminal.typed.get_mut(&id) {
                    *writing = false;
                }
                if result.is_ok() {
                    this.flush_typed(project, id, window, cx);
                }
            });
        })
        .detach();
    }

    /// A key pressed while a terminal has focus. Text is left to the
    /// system's input method, which hands it to the terminal through
    /// [`TerminalInput`].
    fn terminal_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.terminal.active;
        let Some(tab) = self.terminal.tabs.get(active) else {
            return;
        };
        let (bracketed, application_cursor) = (
            tab.screen.bracketed_paste(),
            tab.screen.application_cursor(),
        );
        let stroke = &event.keystroke;
        let held = stroke.modifiers;
        let system = System::current();
        let mac = system == System::Mac;
        // Paste and copy: Cmd on macOS, as the WebView's Edit menu does
        // there; Ctrl+Shift elsewhere, as Ctrl+C and Ctrl+V go to the shell.
        let chord = |letter: &str| {
            stroke.key == letter
                && if mac {
                    held.platform && !held.control
                } else {
                    held.control && held.shift
                }
        };
        if chord("v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let bytes = terminal_screen::paste_bytes(&text, bracketed);
                self.type_into_terminal(bytes, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        // What is selected; nothing when nothing is, as in xterm.js.
        if chord("c") {
            let selected = self
                .terminal
                .tabs
                .get_mut(active)
                .and_then(|tab| tab.screen.selected_text(system));
            if let Some(text) = selected {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            cx.stop_propagation();
            return;
        }
        // Cmd+A selects everything kept, as xterm.js does on macOS; Ctrl+A
        // stays the shell's.
        if mac && stroke.key == "a" && held.platform && !held.control && !held.alt && !held.shift {
            if let Some(tab) = self.terminal.tabs.get_mut(active) {
                tab.screen.select_all();
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        // The window's own shortcuts.
        if held.platform {
            return;
        }
        let key = terminal_screen::Key {
            name: &stroke.key,
            typed: stroke.key_char.as_deref(),
            control: held.control,
            alt: held.alt,
            shift: held.shift,
        };
        if let Some(bytes) = terminal_screen::key_bytes(key, application_cursor, system) {
            self.type_into_terminal(bytes, window, cx);
            cx.stop_propagation();
        }
    }

    /// Where `position` is on the active screen: its row (above or below
    /// it is out of range) and how many cells in from the left.
    fn terminal_pointer(&self, position: Point<Pixels>) -> (i64, f32) {
        let origin = self.terminal.origin.get();
        let x = f32::from(position.x - origin.x) / self.terminal.cell.get();
        let y = f32::from(position.y - origin.y) / LINE_HEIGHT;
        (y.floor() as i64, x)
    }

    fn report_pointer(
        &mut self,
        event: Pointer,
        position: Point<Pixels>,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (row, x) = self.terminal_pointer(position);
        let Some(tab) = self.terminal.tabs.get_mut(self.terminal.active) else {
            return false;
        };
        if !tab.info.running || !tab.screen.reports_mouse() {
            return false;
        }
        let flags = (u8::from(modifiers.shift) << 2)
            | (u8::from(modifiers.alt) << 3)
            | (u8::from(modifiers.control) << 4);
        let bytes = tab.screen.mouse_report(event, row, x, flags);
        self.send_terminal_bytes(bytes, window, cx);
        true
    }

    fn terminal_pointer_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(button) = mouse_code(event.button) else {
            return;
        };
        self.terminal.focus.focus(window);
        if !event.modifiers.shift
            && self.report_pointer(
                Pointer::Down(button),
                event.position,
                event.modifiers,
                window,
                cx,
            )
        {
            self.terminal.reported_button = self
                .terminal
                .tabs
                .get(self.terminal.active)
                .map(|tab| (tab.info.id.clone(), event.button));
            cx.stop_propagation();
            return;
        }
        match event.button {
            MouseButton::Left => self.terminal_press(event, window, cx),
            MouseButton::Right => {
                if System::current() == System::Mac {
                    let (row, x) = self.terminal_pointer(event.position);
                    if let Some(tab) = self.terminal.tabs.get_mut(self.terminal.active)
                        && !u16::try_from(row)
                            .ok()
                            .and_then(|r| tab.screen.selected_cols(r))
                            .is_some_and(|(a, b)| (f32::from(a)..f32::from(b)).contains(&x))
                    {
                        tab.screen.select_from(row, x, 2);
                    }
                }
                self.terminal.menu_position = event.position;
                self.layers.close(Layer::TerminalHosts);
                self.layers.open(Layer::TerminalMenu);
                window.blur();
                cx.notify();
            }
            #[cfg(target_os = "linux")]
            MouseButton::Middle => {
                if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
                    self.terminal_paste(&text, window, cx);
                }
            }
            _ => {}
        }
    }

    fn terminal_paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.terminal.tabs.get(self.terminal.active) {
            self.type_into_terminal(
                terminal_screen::paste_bytes(text, tab.screen.bracketed_paste()),
                window,
                cx,
            );
        }
    }

    fn terminal_popup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.terminal.tabs.get(self.terminal.active);
        let selected = tab.is_some_and(|tab| tab.screen.selection().is_some());
        let action =
            |id, label, icon, disabled, perform: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                Button::new(id)
                    .label(label)
                    .icon(glyph(icon))
                    .small()
                    .ghost()
                    .disabled(disabled)
                    .w_full()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.layers.close(Layer::TerminalMenu);
                        this.terminal.focus.focus(window);
                        perform(this, window, cx);
                        cx.notify();
                    }))
            };
        let menu = div()
            .id("terminal-context-menu")
            .v_flex()
            .p_1()
            .min_w(px(150.))
            .occlude()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(surfaces::surface_border(cx))
            .bg(cx.theme().popover)
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.layers.close(Layer::TerminalMenu);
                cx.notify();
            }))
            .child(action(
                "terminal-copy",
                tr("Copy"),
                "copy",
                !selected,
                |this, _, cx| {
                    if let Some(text) = this
                        .terminal
                        .tabs
                        .get_mut(this.terminal.active)
                        .and_then(|tab| tab.screen.selected_text(System::current()))
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                },
            ))
            .child(action(
                "terminal-paste",
                tr("Paste"),
                "clipboard",
                !tab.is_some_and(|tab| tab.info.running),
                |this, window, cx| {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        this.terminal_paste(&text, window, cx);
                    }
                },
            ))
            .child(action(
                "terminal-select-all",
                tr("Select all"),
                "check-square",
                tab.is_none(),
                |this, _, _| {
                    if let Some(tab) = this.terminal.tabs.get_mut(this.terminal.active) {
                        tab.screen.select_all();
                    }
                },
            ));
        deferred(
            anchored()
                .position_mode(AnchoredPositionMode::Window)
                .position(self.terminal.menu_position)
                .snap_to_window()
                .child(menu),
        )
    }

    /// A press on the screen: a selection begins there, or, with Shift,
    /// the one there is reaches there.
    fn terminal_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (row, x) = self.terminal_pointer(event.position);
        let active = self.terminal.active;
        let Some(tab) = self.terminal.tabs.get_mut(active) else {
            return;
        };
        if event.modifiers.alt {
            tab.screen.select_rectangle(row, x);
        } else if event.modifiers.shift {
            tab.screen.select_to(row, x);
        } else {
            tab.screen.select_from(row, x, event.click_count);
        }
        self.terminal.selecting.set(true);
        self.terminal.alt_press = event
            .modifiers
            .alt
            .then(|| (event.position, std::time::Instant::now()));
        let id = tab.info.id.clone();
        self.terminal.drag_scroll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                let keep = this
                    .update_in(cx, |this, window, cx| {
                        if !this.terminal.selecting.get()
                            || !this.terminal.open
                            || !window.is_window_active()
                            || !this.terminal.focus.is_focused(window)
                        {
                            return false;
                        }
                        let (row, x) = this.terminal_pointer(window.mouse_position());
                        let active = this.terminal.active;
                        let Some(tab) = this
                            .terminal
                            .tabs
                            .get_mut(active)
                            .filter(|tab| tab.info.id == id)
                        else {
                            return false;
                        };
                        if tab.screen.scroll_selection(row, x) {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// The pointer moved while a selection is dragged, wherever it is.
    fn terminal_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.terminal.selecting.set(false);
            return;
        }
        let (row, x) = self.terminal_pointer(event.position);
        let active = self.terminal.active;
        if let Some(tab) = self.terminal.tabs.get_mut(active) {
            tab.screen.select_to(row, x);
            cx.notify();
        }
    }

    /// The input method typed `text`: it goes to the terminal, and what
    /// was being composed is done.
    fn terminal_commit(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.composition.commit(text) {
            self.type_into_terminal(text.into_bytes(), window, cx);
        }
        cx.notify();
    }

    /// The input method is composing `text`, shown at the cursor.
    fn terminal_compose(
        &mut self,
        text: &str,
        caret: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        self.terminal.composition.mark(text, caret);
        let active = self.terminal.active;
        if let Some(tab) = self.terminal.tabs.get_mut(active) {
            tab.screen.follow();
        }
        cx.notify();
    }

    /// The input method let go of what it was composing.
    fn terminal_unmark(&mut self, cx: &mut Context<Self>) {
        self.terminal.composition.unmark();
        cx.notify();
    }

    /// Where the composition's text from `range` is drawn, for the input
    /// method's list of candidates.
    fn terminal_ime_bounds(
        &self,
        range: Range<usize>,
        window: &mut Window,
        cx: &App,
    ) -> Option<Bounds<Pixels>> {
        let tab = self.terminal.tabs.get(self.terminal.active)?;
        let (row, col) = tab.screen.typing_at();
        let width = self.terminal.cell.get();
        let origin = self.terminal.origin.get();
        let prefix = self.terminal.composition.prefix(range.start);
        let shift = if prefix.is_empty() {
            px(0.)
        } else {
            let run = TextRun {
                len: prefix.len(),
                font: font(cx.theme().mono_font_family.clone()),
                color: cx.theme().foreground,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(prefix.into(), px(FONT_SIZE), &[run], None)
                .width
        };
        Some(Bounds::new(
            point(
                origin.x + px(f32::from(col) * width) + shift,
                origin.y + px(f32::from(row) * LINE_HEIGHT),
            ),
            size(px(width), px(LINE_HEIGHT)),
        ))
    }

    /// Gives every terminal of the dock `rows` by `cols`.
    fn resize_terminals(&mut self, rows: u16, cols: u16, cx: &mut Context<Self>) {
        self.terminal.size.set((rows, cols));
        let Some(project) = self.terminal.project.clone() else {
            return;
        };
        for tab in &mut self.terminal.tabs {
            if tab.screen.resize(rows, cols) && tab.info.running {
                let reply =
                    self.backend
                        .resize_terminal(project.clone(), tab.info.id.clone(), rows, cols);
                cx.background_executor()
                    .spawn(async move {
                        let _ = receive(reply).await;
                    })
                    .detach();
            }
        }
        cx.notify();
    }

    /// Stops a terminal and takes its tab away.
    fn close_terminal_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.terminal.tabs.len() {
            return;
        }
        let tab = self.terminal.tabs.remove(index);
        self.terminal.polls.remove(&tab.info.id);
        self.terminal.typed.remove(&tab.info.id);
        if let Some(project) = self.terminal.project.clone() {
            let reply = self.backend.close_terminal(project, tab.info.id);
            cx.spawn_in(window, async move |this, cx| {
                if let Err(error) = receive(reply).await {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(error);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        self.terminal.active = self
            .terminal
            .active
            .min(self.terminal.tabs.len().saturating_sub(1));
        cx.notify();
    }

    /// The saved SSH hosts a terminal can be opened on.
    fn terminal_hosts_menu(&self, cx: &mut Context<Self>) -> Div {
        let mut menu = div()
            .v_flex()
            .min_w(px(200.))
            .p_1()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(surfaces::surface_border(cx))
            .bg(cx.theme().popover)
            .shadow_md();
        let hosts = self
            .environments
            .as_ref()
            .map(|environments| environments.hosts.as_slice())
            .unwrap_or_default();
        if hosts.is_empty() {
            menu = menu.child(
                div()
                    .p_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr(
                        "No SSH host is saved; add one in Settings, Environments.",
                    )),
            );
        }
        for (index, host) in hosts.iter().enumerate() {
            let context = format!("ssh:{}", host.alias);
            menu = menu.child(
                Button::new(("terminal-host", index))
                    .label(host.alias.clone())
                    .icon(glyph("server"))
                    .small()
                    .ghost()
                    .w_full()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_terminal_in(Some(context.clone()), None, window, cx)
                    })),
            );
        }
        menu
    }

    /// The dock, when it is shown.
    pub(super) fn render_terminal_dock(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.terminal.open {
            return None;
        }
        let theme = cx.theme();
        let (muted, border, foreground, background, selection) = (
            theme.muted_foreground,
            theme.border,
            theme.foreground,
            theme.background,
            theme.selection,
        );
        let mono = theme.mono_font_family.clone();
        let showing = self.terminal.project == self.state.project;
        let mut tabs = div()
            .h_flex()
            .gap_1()
            .flex_1()
            .min_w_0()
            .overflow_x_hidden();
        if showing {
            for (index, tab) in self.terminal.tabs.iter().enumerate() {
                let title = tab_title(&tab.info);
                let label = if tab.info.running {
                    title
                } else {
                    crate::i18n::fill(tr("{} (ended)"), &[&title])
                };
                tabs = tabs.child(
                    div()
                        .h_flex()
                        .child(
                            Button::new(("terminal-tab", index))
                                .label(label)
                                .icon(glyph("terminal"))
                                .xsmall()
                                .ghost()
                                .selected(index == self.terminal.active)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.terminal.active = index;
                                    this.terminal.composition = Composition::default();
                                    this.terminal.focus.focus(window);
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button(("terminal-close", index), "close", "Close this terminal")
                                .xsmall()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_terminal_tab(index, window, cx)
                                })),
                        ),
                );
            }
        }
        let hosts_open = self.layers.contains(Layer::TerminalHosts);
        let mut host_button = div().relative().child(
            icon_button(
                "terminal-on-host",
                "server",
                "Open a terminal on an SSH host",
            )
            .xsmall()
            .selected(hosts_open)
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.layers.close(Layer::TerminalHosts) {
                    // Escape then closes the menu, not the shell's.
                    window.blur();
                    this.load_environments(window, cx);
                    this.layers.open(Layer::TerminalHosts);
                }
                cx.notify();
            })),
        );
        if hosts_open {
            // Above the button: the dock is at the window's foot.
            host_button = host_button.child(deferred(
                self.terminal_hosts_menu(cx)
                    .absolute()
                    .bottom(px(28.))
                    .right_0(),
            ));
        }
        let header = div()
            .h_flex()
            .gap_1()
            .px_2()
            .h(px(32.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(border)
            .child(tabs)
            .child(
                icon_button("terminal-new", "plus", "Open a terminal on this computer")
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_terminal_in(None, None, window, cx)
                    })),
            )
            .child(host_button)
            .child(
                icon_button(
                    "terminal-system",
                    "external-link",
                    "Open the system's terminal in the project's folder",
                )
                .xsmall()
                .on_click(cx.listener(|this, _, _, cx| this.open_terminal(cx))),
            )
            .child(
                icon_button(
                    "terminal-hide",
                    "chevron-down",
                    "Hide the terminals; they keep running",
                )
                .xsmall()
                .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal_dock(window, cx))),
            );
        let tab = self
            .terminal
            .tabs
            .get(self.terminal.active)
            .filter(|_| showing);
        let mut body = div()
            .id("terminal-screen")
            .relative()
            .flex_1()
            .min_h_0()
            .px_2()
            .py_1()
            .overflow_hidden()
            .font_family(mono.clone())
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .track_focus(&self.terminal.focus)
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::terminal_pointer_down))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(Self::terminal_pointer_down),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(Self::terminal_pointer_down))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if !event.modifiers.shift
                    && !this.terminal.selecting.get()
                    && !this.layers.contains(Layer::TerminalMenu)
                {
                    this.report_pointer(
                        Pointer::Move(event.pressed_button.and_then(mouse_code)),
                        event.position,
                        event.modifiers,
                        window,
                        cx,
                    );
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.terminal_key(event, window, cx)
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                let delta = event.delta.pixel_delta(px(LINE_HEIGHT));
                let lines = (f32::from(delta.y) / LINE_HEIGHT).round() as i32;
                if !event.modifiers.shift
                    && this.report_pointer(
                        Pointer::Wheel(lines),
                        event.position,
                        event.modifiers,
                        window,
                        cx,
                    )
                {
                    cx.stop_propagation();
                    return;
                }
                let active = this.terminal.active;
                if let Some(tab) = this.terminal.tabs.get_mut(active) {
                    tab.screen.scroll(lines);
                    cx.notify();
                }
            }));
        // Measures the font's cell and the room there is, and asks for the
        // size that fits; then takes the input method's text and follows a
        // selection dragged anywhere in the window.
        let (cell, size) = (self.terminal.cell.clone(), self.terminal.size.clone());
        let (origin, selecting) = (
            self.terminal.origin.clone(),
            self.terminal.selecting.clone(),
        );
        let focus = self.terminal.focus.clone();
        let entity = cx.entity();
        let weak = entity.downgrade();
        let dragged = weak.clone();
        let measure_font = font(mono);
        body = body.child(
            canvas(
                move |bounds, window, cx| {
                    origin.set(bounds.origin + point(px(PAD_X), px(PAD_Y)));
                    let system = window.text_system();
                    let id = system.resolve_font(&measure_font);
                    if let Ok(advance) = system.advance(id, px(FONT_SIZE), 'M') {
                        cell.set(f32::from(advance.width).max(1.));
                    }
                    let cols =
                        (f32::from(bounds.size.width - px(2. * PAD_X)) / cell.get()).floor() as u16;
                    let rows = (f32::from(bounds.size.height - px(2. * PAD_Y)) / LINE_HEIGHT)
                        .floor() as u16;
                    let wanted = (rows.clamp(2, 500), cols.clamp(2, 1000));
                    if wanted != size.get() {
                        size.set(wanted);
                        window.defer(cx, move |_, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.resize_terminals(wanted.0, wanted.1, cx)
                            });
                        });
                    }
                },
                move |_, _, window, cx| {
                    window.handle_input(
                        &focus,
                        TerminalInput {
                            workspace: entity.clone(),
                        },
                        cx,
                    );
                    let moving = selecting.clone();
                    let weak = dragged.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && moving.get() {
                            let _ = weak.update(cx, |this, cx| this.terminal_drag(event, cx));
                        }
                    });
                    let released = selecting.clone();
                    let weak = dragged.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let _ = weak.update(cx, |this, cx| {
                            if event.button == MouseButton::Left && released.replace(false) {
                                if let Some((start, time)) = this.terminal.alt_press.take()
                                    && event.modifiers.alt
                                    && time.elapsed() < std::time::Duration::from_millis(500)
                                    && (start.x - event.position.x).abs() <= px(2.)
                                    && (start.y - event.position.y).abs() <= px(2.)
                                {
                                    let (row, x) = this.terminal_pointer(event.position);
                                    if let Some(tab) = this.terminal.tabs.get(this.terminal.active)
                                        && tab.screen.selection().is_none()
                                    {
                                        let bytes = tab.screen.cursor_keys_to(row, x);
                                        this.type_into_terminal(bytes, window, cx);
                                    }
                                }
                                #[cfg(target_os = "linux")]
                                if let Some(text) = this
                                    .terminal
                                    .tabs
                                    .get_mut(this.terminal.active)
                                    .and_then(|tab| tab.screen.selected_text(System::Linux))
                                {
                                    cx.write_to_primary(ClipboardItem::new_string(text));
                                }
                            }
                            if this
                                .terminal
                                .reported_button
                                .as_ref()
                                .is_some_and(|(_, button)| *button == event.button)
                                && let Some((id, button)) = this.terminal.reported_button.take()
                                && this
                                    .terminal
                                    .tabs
                                    .get(this.terminal.active)
                                    .is_some_and(|tab| tab.info.id == id)
                                && let Some(code) = mouse_code(button)
                            {
                                this.report_pointer(
                                    Pointer::Up(code),
                                    event.position,
                                    event.modifiers,
                                    window,
                                    cx,
                                );
                            }
                        });
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        match tab {
            None => {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(tr("No terminal is open. + opens one on this computer.")),
                );
            }
            Some(tab) => {
                let default_fg = rgb_of(foreground);
                let default_bg = rgb_of(background);
                let width = self.terminal.cell.get();
                // What is selected, under the text, as xterm.js draws it.
                let (rows, _) = tab.screen.size();
                for row in 0..rows {
                    if let Some((from, to)) = tab.screen.selected_cols(row) {
                        body = body.child(
                            div()
                                .absolute()
                                .left(px(PAD_X + f32::from(from) * width))
                                .top(px(PAD_Y + f32::from(row) * LINE_HEIGHT))
                                .w(px(f32::from(to - from) * width))
                                .h(px(LINE_HEIGHT))
                                .bg(selection),
                        );
                    }
                }
                for (number, runs) in tab.screen.rows().into_iter().enumerate() {
                    let mut text = String::new();
                    let mut highlights = Vec::new();
                    for run in runs {
                        let start = text.len();
                        text.push_str(&run.text);
                        let style = run.style;
                        let (mut fg, mut bg) = (
                            terminal_screen::rgb(style.fg, default_fg),
                            (style.bg != vt100::Color::Default)
                                .then(|| terminal_screen::rgb(style.bg, default_bg)),
                        );
                        if style.inverse {
                            let swapped = bg.unwrap_or(default_bg);
                            bg = Some(fg);
                            fg = swapped;
                        }
                        highlights.push((
                            start..text.len(),
                            HighlightStyle {
                                color: Some(colour(fg)),
                                background_color: bg.map(colour),
                                font_weight: style.bold.then_some(FontWeight::MEDIUM),
                                font_style: style.italic.then_some(FontStyle::Italic),
                                underline: style.underline.then(|| UnderlineStyle {
                                    thickness: px(1.),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            },
                        ));
                    }
                    body = body.child(
                        div()
                            .id(("terminal-row", number))
                            .h(px(LINE_HEIGHT))
                            .whitespace_nowrap()
                            .child(StyledText::new(text).with_highlights(highlights)),
                    );
                }
                if let Some((row, col)) = tab.screen.cursor_at() {
                    body = body.child(
                        div()
                            .absolute()
                            .left(px(PAD_X + f32::from(col) * width))
                            .top(px(PAD_Y + f32::from(row) * LINE_HEIGHT))
                            .w(px(width))
                            .h(px(LINE_HEIGHT))
                            .bg(foreground.opacity(0.45)),
                    );
                }
                // What the input method is composing, over the cursor and
                // underlined until it is typed, as xterm.js shows it.
                if let Some(text) = self.terminal.composition.marked() {
                    let (row, col) = tab.screen.typing_at();
                    body = body.child(
                        div()
                            .absolute()
                            .left(px(PAD_X + f32::from(col) * width))
                            .top(px(PAD_Y + f32::from(row) * LINE_HEIGHT))
                            .h(px(LINE_HEIGHT))
                            .whitespace_nowrap()
                            .bg(background)
                            .text_color(foreground)
                            .border_b_1()
                            .border_color(foreground)
                            .child(text.to_owned()),
                    );
                }
                // Scrolled back: say so, with the way back to what is live.
                let back = tab.screen.scrolled();
                if back > 0 {
                    body = body.child(
                        div()
                            .absolute()
                            .top_1()
                            .right_2()
                            .h_flex()
                            .gap_1()
                            .px_2()
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .bg(background)
                            .text_xs()
                            .text_color(muted)
                            .child(crate::i18n::fill(tr("{} lines back"), &[&back]))
                            .child(
                                Button::new("terminal-follow")
                                    .label(tr("Back to live"))
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let active = this.terminal.active;
                                        if let Some(tab) = this.terminal.tabs.get_mut(active) {
                                            tab.screen.follow();
                                            cx.notify();
                                        }
                                    })),
                            ),
                    );
                }
                if !tab.info.running {
                    body = body.child(div().text_xs().text_color(muted).child(crate::i18n::fill(
                        tr("The terminal ended (exit code {})."),
                        &[&tab.screen.exit.unwrap_or_default()],
                    )));
                }
            }
        }
        Some(
            div()
                .v_flex()
                .h(px(DOCK_HEIGHT))
                .flex_shrink_0()
                .border_t_1()
                .border_color(border)
                .bg(background)
                .child(header)
                .child(body)
                .when(self.layers.contains(Layer::TerminalMenu), |dock| {
                    dock.child(self.terminal_popup(cx))
                }),
        )
    }
}

fn mouse_code(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    }
}

/// The system's input method, typing into the terminal that has focus:
/// what it composes is shown at the cursor and only what it commits is
/// sent, as through xterm.js's hidden text field. The terminal holds no
/// text the input method could edit; its document is the composition.
struct TerminalInput {
    workspace: Entity<Workspace>,
}

impl InputHandler for TerminalInput {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self
                .workspace
                .read(cx)
                .terminal
                .composition
                .selected_range(),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.workspace.read(cx).terminal.composition.marked_range()
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let (text, range) = self
            .workspace
            .read(cx)
            .terminal
            .composition
            .text_for_range(range_utf16);
        *adjusted_range = Some(range);
        Some(text)
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.workspace
            .update(cx, |this, cx| this.terminal_commit(text, window, cx));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.workspace.update(cx, |this, cx| {
            this.terminal_compose(new_text, new_selected_range, cx)
        });
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.workspace
            .update(cx, |this, cx| this.terminal_unmark(cx));
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.workspace
            .read(cx)
            .terminal_ime_bounds(range_utf16, window, cx)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    /// A held key repeats, as in a terminal, rather than offering accents:
    /// the terminal has no typed text an accent could replace.
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

fn rgb_of(colour: Hsla) -> (u8, u8, u8) {
    let rgba = colour.to_rgb();
    (
        (rgba.r * 255.).round() as u8,
        (rgba.g * 255.).round() as u8,
        (rgba.b * 255.).round() as u8,
    )
}

fn colour((r, g, b): (u8, u8, u8)) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    }
    .into()
}

/// A terminal's tab title in the interface's language, at draw time: this
/// computer's is named by the host in English, a host's is its alias.
fn tab_title(info: &TerminalInfo) -> String {
    if info.context_id == "local" {
        tr("This computer").to_owned()
    } else {
        info.title.clone()
    }
}

#[cfg(test)]
mod tab_title_tests {
    use super::{TerminalInfo, tab_title};
    use crate::i18n::tr;

    #[test]
    fn this_computers_terminal_is_named_in_the_interfaces_language() {
        let info = |context: &str, title: &str| TerminalInfo {
            id: "t".into(),
            project_id: "p".into(),
            context_id: context.into(),
            title: title.into(),
            kind: "shell".into(),
            display_cwd: String::new(),
            running: true,
        };
        assert_eq!(
            tab_title(&info("local", "This computer")),
            tr("This computer")
        );
        assert_eq!(tab_title(&info("ssh-1", "gpu-box")), "gpu-box");
        // Drawn through it, not from the stored title.
        let view = include_str!("terminal_view.rs");
        assert!(view.contains("let title = tab_title(&tab.info);"));
    }
}
