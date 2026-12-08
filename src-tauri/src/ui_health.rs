//! Window-scoped renderer liveness and native recovery. No Run cancellation.
use crate::workspace_surface::WorkspaceManager;
use crate::workspace_surface::WorkspaceSurface;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use wisp_dto::{UiHealthSnapshot, UiPerfHotspot};

const STALE: Duration = Duration::from_secs(60);
const COOLDOWN: Duration = Duration::from_secs(120);

/// Upper bound on the fault text kept from a heartbeat (the sender already
/// sends one line of at most 160 characters).
const FAULT_MAX_CHARS: usize = 200;

/// Upper bounds on the attributed performance lines kept from a heartbeat (the
/// sender already sends at most 8 lines with labels of at most 48 characters).
const HOTSPOTS_MAX: usize = 8;
const HOTSPOT_LABEL_MAX_CHARS: usize = 64;

/// Keep only the characters a code-defined label can contain, so a heartbeat
/// cannot carry free text into the log through a label.
fn bounded_label(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '#' | '-' | ' '))
        .take(HOTSPOT_LABEL_MAX_CHARS)
        .collect()
}

fn bounded_hotspots(mut hotspots: Vec<UiPerfHotspot>) -> Vec<UiPerfHotspot> {
    hotspots.truncate(HOTSPOTS_MAX);
    for hotspot in &mut hotspots {
        hotspot.kind = bounded_label(&hotspot.kind);
        hotspot.label = bounded_label(&hotspot.label);
    }
    hotspots
}

fn bounded_fault(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(FAULT_MAX_CHARS)
        .collect()
}

#[derive(Debug)]
struct WindowHealth {
    last_beat: Instant,
    focused: bool,
    last_attempt: Option<Instant>,
    last_log: Option<Instant>,
    snapshot: UiHealthSnapshot,
}

impl WindowHealth {
    fn new(now: Instant) -> Self {
        Self {
            last_beat: now,
            focused: false,
            last_attempt: None,
            last_log: None,
            snapshot: UiHealthSnapshot::default(),
        }
    }

    fn focus(&mut self, focused: bool, now: Instant) {
        // Background timer throttling is not failure. Allow a full grace period
        // on returning to this window, without borrowing any other window's beat.
        if !focused || !self.focused {
            self.last_beat = now;
        }
        self.focused = focused;
    }

    fn reserve_recovery(&mut self, now: Instant) -> bool {
        if !self.focused || now.duration_since(self.last_beat) < STALE {
            return false;
        }
        if self
            .last_attempt
            .is_some_and(|last| now.duration_since(last) < COOLDOWN)
        {
            return false;
        }
        // Rate limit attempts, including failed reloads. Do not disarm when a
        // reload succeeds: a renderer that never boots must remain recoverable.
        self.last_attempt = Some(now);
        true
    }
}

#[derive(Default)]
struct HealthRegistry {
    windows: HashMap<String, WindowHealth>,
    last_focused: Option<String>,
}

fn registry() -> &'static Mutex<HealthRegistry> {
    static REGISTRY: OnceLock<Mutex<HealthRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

pub(crate) fn note_focus(label: &str, focused: bool) {
    if label == "pet" {
        return;
    }
    let now = Instant::now();
    let mut registry = registry().lock().unwrap();
    registry
        .windows
        .entry(label.to_string())
        .or_insert_with(|| WindowHealth::new(now))
        .focus(focused, now);
    if focused {
        registry.last_focused = Some(label.to_string());
    }
}

pub(crate) fn remove_window(label: &str) {
    let mut registry = registry().lock().unwrap();
    registry.windows.remove(label);
    if registry.last_focused.as_deref() == Some(label) {
        registry.last_focused = None;
    }
}

#[tauri::command]
pub(crate) fn ui_heartbeat(window: WorkspaceSurface, snapshot: Option<UiHealthSnapshot>) {
    if window.label() == "pet" {
        return;
    }
    let now = Instant::now();
    let mut registry = registry().lock().unwrap();
    let health = registry
        .windows
        .entry(window.label().to_string())
        .or_insert_with(|| WindowHealth::new(now));
    health.last_beat = now;
    let mut snapshot = snapshot.unwrap_or_default();
    snapshot.first_fault = bounded_fault(&snapshot.first_fault);
    snapshot.first_invalid_args = bounded_fault(&snapshot.first_invalid_args);
    snapshot.hotspots = bounded_hotspots(std::mem::take(&mut snapshot.hotspots));
    // Once per document: the minute summary repeats the counters, the fault
    // text only needs one line to find.
    if health.snapshot.first_fault.is_empty() && !snapshot.first_fault.is_empty() {
        tracing::warn!(target: "wisp", window = window.label(), fault = %snapshot.first_fault,
            "webview fault");
    }
    if health.snapshot.first_invalid_args.is_empty() && !snapshot.first_invalid_args.is_empty() {
        tracing::warn!(target: "wisp", window = window.label(),
            invoke = %snapshot.first_invalid_args, "webview invalid args");
    }
    // Heartbeats arrive more often than log lines; preserve the maximum of
    // their intervals until the next log, then start a fresh minute.
    snapshot.recent_longest_task_ms = snapshot
        .recent_longest_task_ms
        .max(health.snapshot.recent_longest_task_ms);
    health.snapshot = snapshot;
    if health
        .last_log
        .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(60))
    {
        health.last_log = Some(now);
        // Numeric summaries only: no prompts, tool arguments, URLs or error text.
        tracing::info!(target: "wisp", window = window.label(), focused = health.focused,
            diagnostics = ?health.snapshot, "webview health");
        health.snapshot.recent_longest_task_ms = 0;
    }
}

pub(crate) async fn run_watchdog(app: AppHandle) {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let windows = app.workspace_surfaces();
        registry()
            .lock()
            .unwrap()
            .windows
            .retain(|label, _| windows.contains_key(label));
        for (label, window) in windows {
            if label == "pet" {
                continue;
            }
            let focused = window.is_focused().unwrap_or(false);
            let now = Instant::now();
            let recover = {
                let mut registry = registry().lock().unwrap();
                let health = registry
                    .windows
                    .entry(label.clone())
                    .or_insert_with(|| WindowHealth::new(now));
                health.focus(focused, now);
                health.reserve_recovery(now)
            };
            if recover {
                reload_window(&window, "heartbeat timeout");
            }
        }
    }
}

pub(crate) fn reload_window(window: &WorkspaceSurface, reason: &str) {
    // Reload only the WebView; AppState, agent runtimes and RunManager stay alive.
    let now = Instant::now();
    {
        let mut registry = registry().lock().unwrap();
        let health = registry
            .windows
            .entry(window.label().to_string())
            .or_insert_with(|| WindowHealth::new(now));
        health.last_attempt = Some(now);
        health.last_beat = now;
    }
    let result = window.reload();
    tracing::warn!(target: "wisp", window = window.label(), reason,
        success = result.is_ok(), error = ?result.err(), "webview recovery requested");
}

pub(crate) fn stop_window_agent(window: &WorkspaceSurface) {
    let app = window.app_handle().clone();
    let Some(state) = app.try_state::<crate::AppState>() else {
        return;
    };
    // Never pass None to stop_agent: its legacy meaning is all sessions.
    let Some(session_id) = state
        .active_frame(window.label())
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    tracing::info!(target: "wisp", window = window.label(), "native stop requested");
    tauri::async_runtime::spawn(async move {
        if let Err(error) = crate::agent_turn::stop_agent(app.state(), Some(session_id)).await {
            tracing::warn!(target: "wisp", %error, "native stop failed");
        }
    });
}

#[cfg(target_os = "windows")]
pub(crate) fn last_workspace_window(app: &AppHandle) -> Option<WorkspaceSurface> {
    let label = registry().lock().unwrap().last_focused.clone();
    label
        .and_then(|label| app.workspace_surface(&label))
        .or_else(|| app.workspace_surface("main"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_text_is_one_bounded_line() {
        assert_eq!(bounded_fault(""), "");
        assert_eq!(
            bounded_fault("panicked at ui/src/a.rs:1:2: boom\nStack:\n  x"),
            "panicked at ui/src/a.rs:1:2: boom"
        );
        let long = "字".repeat(FAULT_MAX_CHARS + 5);
        assert_eq!(bounded_fault(&long).chars().count(), FAULT_MAX_CHARS);
    }

    #[test]
    fn hotspots_keep_a_bounded_count_of_code_shaped_labels() {
        let hotspot = |label: &str| UiPerfHotspot {
            kind: "block".into(),
            label: label.into(),
            slow: 1,
            ..Default::default()
        };
        let mut sent = vec![
            hotspot("event:agent.ToolResult"),
            hotspot("click button.side-row#x"),
            hotspot("private \"text\"\n/Users/me/笔记.md"),
            hotspot(&"a".repeat(HOTSPOT_LABEL_MAX_CHARS + 5)),
        ];
        sent.extend((0..HOTSPOTS_MAX).map(|_| hotspot("transcript.project")));
        let kept = bounded_hotspots(sent);
        assert_eq!(kept.len(), HOTSPOTS_MAX);
        assert_eq!(kept[0].label, "event:agent.ToolResult");
        assert_eq!(kept[1].label, "click button.side-row#x");
        assert_eq!(kept[2].label, "private textUsersme.md");
        assert_eq!(kept[3].label.len(), HOTSPOT_LABEL_MAX_CHARS);
        assert_eq!(kept[0].slow, 1);
    }

    #[test]
    fn healthy_window_cannot_mask_another_window_and_cooldowns_are_independent() {
        let start = Instant::now();
        let mut windows = HashMap::from([
            ("main", WindowHealth::new(start)),
            ("project-a", WindowHealth::new(start)),
        ]);
        for health in windows.values_mut() {
            health.focus(true, start);
        }
        windows.get_mut("main").unwrap().last_beat = start + Duration::from_secs(59);
        let now = start + STALE;
        assert!(!windows.get_mut("main").unwrap().reserve_recovery(now));
        assert!(windows.get_mut("project-a").unwrap().reserve_recovery(now));
        assert!(!windows
            .get_mut("project-a")
            .unwrap()
            .reserve_recovery(now + Duration::from_secs(10)));
        assert!(windows
            .get_mut("main")
            .unwrap()
            .reserve_recovery(now + STALE));
    }

    #[test]
    fn silent_startup_and_failed_reloads_remain_recoverable() {
        let now = Instant::now();
        let mut health = WindowHealth::new(now);
        health.focus(true, now);
        assert!(!health.reserve_recovery(now + STALE - Duration::from_secs(1)));
        assert!(health.reserve_recovery(now + STALE));
        assert!(health.reserve_recovery(now + STALE + COOLDOWN));
        health.last_beat = now + STALE + COOLDOWN;
        assert!(!health.reserve_recovery(health.last_beat + Duration::from_secs(5)));
    }

    #[test]
    fn background_and_focus_transitions_get_a_grace_period() {
        let now = Instant::now();
        let later = now + Duration::from_secs(600);
        let mut health = WindowHealth::new(now);
        health.focus(false, now);
        assert!(!health.reserve_recovery(later));
        health.focus(true, later);
        assert!(!health.reserve_recovery(later));
        health.focus(true, later + STALE);
        assert!(health.reserve_recovery(later + STALE));
    }
}
