use crate::app_support::{
    allow_drop, attention_label, attention_reason_key, bucket_sessions_by_date, compose_icon,
    drag_session_id, load_collapsed_folders, load_view_pref, nest_branch_sessions,
    save_collapsed_folders, save_view_pref, start_conversation_drag, start_folder_drag,
    AvailableUpdate, FolderModal,
};
use crate::bindings::is_mac;
use crate::dto::*;
use crate::i18n::{t, tf, Locale};
use crate::window_capture_escape;
use leptos::*;
use std::collections::{HashMap, HashSet};

/// Whether a parent's nested rows are in use: the parent or one of its children is the
/// open conversation, or a child is running / waiting on the user.
fn nest_in_use(
    parent: &str,
    kids: &[String],
    active: Option<&str>,
    running: &HashSet<String>,
    attention: &HashSet<String>,
) -> bool {
    active.is_some_and(|id| id == parent || kids.iter().any(|kid| kid == id))
        || kids
            .iter()
            .any(|kid| running.contains(kid) || attention.contains(kid))
}

/// The rows a Shift-click covers: everything from the anchor to the target, inclusive,
/// in the order the list shows them. `None` when either end is not on screen, so the
/// click falls back to toggling the one row.
fn selection_range(order: &[String], anchor: &str, target: &str) -> Option<Vec<String>> {
    let from = order.iter().position(|id| id == anchor)?;
    let to = order.iter().position(|id| id == target)?;
    let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
    Some(order[lo..=hi].to_vec())
}

/// Selectable conversation rows in on-screen order. Rows inside a collapsed group or
/// nest are skipped: a range covers only what the user can see between its two ends.
fn visible_session_ids() -> Vec<String> {
    use wasm_bindgen::JsCast;
    let Some(nodes) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|doc| {
            doc.query_selector_all(".side-list .side-item.ses[data-session-id]")
                .ok()
        })
    else {
        return Vec::new();
    };
    (0..nodes.length())
        .filter_map(|i| nodes.item(i))
        .filter_map(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|el| el.offset_parent().is_some())
        .filter_map(|el| el.get_attribute("data-session-id"))
        .collect()
}

#[cfg(test)]
mod selection_range_tests {
    use super::selection_range;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn a_range_runs_between_its_ends_in_either_direction() {
        let order = ids(&["a", "b", "c", "d"]);
        assert_eq!(
            selection_range(&order, "b", "d"),
            Some(ids(&["b", "c", "d"]))
        );
        assert_eq!(
            selection_range(&order, "d", "b"),
            Some(ids(&["b", "c", "d"]))
        );
        assert_eq!(selection_range(&order, "c", "c"), Some(ids(&["c"])));
    }

    #[test]
    fn a_range_needs_both_ends_on_screen() {
        let order = ids(&["a", "b"]);
        assert_eq!(selection_range(&order, "gone", "b"), None);
        assert_eq!(selection_range(&order, "a", "gone"), None);
    }
}

#[cfg(test)]
mod nest_tests {
    use super::nest_in_use;
    use std::collections::HashSet;

    #[test]
    fn nest_opens_for_its_family_and_for_busy_children_only() {
        let kids = vec!["kid".to_string()];
        let none = HashSet::new();
        let busy_kid: HashSet<String> = ["kid".to_string()].into();
        let busy_parent: HashSet<String> = ["main".to_string()].into();
        assert!(nest_in_use("main", &kids, Some("main"), &none, &none));
        assert!(nest_in_use("main", &kids, Some("kid"), &none, &none));
        assert!(!nest_in_use("main", &kids, Some("other"), &none, &none));
        assert!(!nest_in_use("main", &kids, None, &none, &none));
        assert!(nest_in_use("main", &kids, Some("other"), &busy_kid, &none));
        assert!(nest_in_use("main", &kids, None, &none, &busy_kid));
        // A busy parent already shows its own status; that alone does not unfold it.
        assert!(!nest_in_use(
            "main",
            &kids,
            Some("other"),
            &busy_parent,
            &busy_parent
        ));
    }
}

/// Secondary nav entry. `tier` names the window-height breakpoint in sidebar.css
/// below which the entry leaves the inline nav for the "More" flyout.
type NavEntry = (
    &'static str,
    &'static str,
    &'static str,
    Signal<bool>,
    Callback<web_sys::MouseEvent>,
);

const SIDEBAR_NAV_FOLD_PREF_KEY: &str = "wisp-sidebar-nav";
/// The tiered entries in `nav_entries`: the most the inline nav can show.
const NAV_INLINE_MAX: usize = 5;
const NAV_INLINE_PREFS: [&str; 6] = ["auto", "folded", "1", "2", "3", "5"];

/// How many tiered entries stay inline. `None` follows the window height,
/// `Some(0)` is the manual fold, and any other count was dragged. One short of
/// all is never stored: see `nav_inline_rows`.
fn parse_nav_inline_pref(value: &str) -> Option<usize> {
    match value {
        "folded" => Some(0),
        other => other
            .parse()
            .ok()
            .filter(|count| (1..=NAV_INLINE_MAX).contains(count) && *count != NAV_INLINE_MAX - 1),
    }
}

fn nav_inline_pref_value(inline: Option<usize>) -> String {
    match inline {
        None => "auto".into(),
        Some(0) => "folded".into(),
        Some(count) => count.to_string(),
    }
}

/// The count the height tiers in sidebar.css leave inline at this window
/// height. Keep the two breakpoints in step with that file.
fn auto_nav_inline(window_height: f64) -> usize {
    if window_height <= 640.0 {
        0
    } else if window_height <= 820.0 {
        1
    } else {
        NAV_INLINE_MAX
    }
}

/// The nav rows the tiered entries take at this count. Hidden entries share
/// one "More" row, so hiding a single entry would free nothing.
fn nav_inline_rows(count: usize) -> usize {
    if count >= NAV_INLINE_MAX {
        NAV_INLINE_MAX
    } else {
        count + 1
    }
}

/// The count a drag of `dy` px lands on when it started at `start` entries
/// and one nav row is `step` px tall: the bar follows the pointer row by row.
fn dragged_nav_inline(start: usize, dy: f64, step: f64) -> usize {
    let moved = if step > 0.0 { (dy / step).round() } else { 0.0 };
    let rows = (nav_inline_rows(start) as f64 + moved).clamp(1.0, NAV_INLINE_MAX as f64) as usize;
    if rows == NAV_INLINE_MAX {
        NAV_INLINE_MAX
    } else {
        rows - 1
    }
}

/// A drag that ends where the window height would put the nav anyway goes
/// back to following the window.
fn settle_nav_inline(count: usize, window_height: f64) -> Option<usize> {
    (count != auto_nav_inline(window_height)).then_some(count)
}

fn window_height() -> f64 {
    web_sys::window()
        .and_then(|window| window.inner_height().ok())
        .and_then(|height| height.as_f64())
        .unwrap_or(900.0)
}

#[cfg(test)]
mod nav_inline_tests {
    use super::{
        auto_nav_inline, dragged_nav_inline, nav_inline_pref_value, parse_nav_inline_pref,
        settle_nav_inline, NAV_INLINE_MAX, NAV_INLINE_PREFS,
    };

    #[test]
    fn nav_inline_pref_round_trips_and_defaults_to_auto() {
        assert_eq!(parse_nav_inline_pref("auto"), None);
        assert_eq!(parse_nav_inline_pref(""), None);
        assert_eq!(parse_nav_inline_pref("unknown"), None);
        assert_eq!(parse_nav_inline_pref("0"), None);
        assert_eq!(parse_nav_inline_pref("6"), None);
        // Four inline plus "More" is as tall as all five, so it is not a state.
        assert_eq!(parse_nav_inline_pref("4"), None);
        for inline in [None, Some(0), Some(1), Some(3), Some(NAV_INLINE_MAX)] {
            let value = nav_inline_pref_value(inline);
            assert!(NAV_INLINE_PREFS.contains(&value.as_str()));
            assert_eq!(parse_nav_inline_pref(&value), inline);
        }
    }

    #[test]
    fn a_drag_moves_the_nav_one_row_at_a_time_and_stops_at_both_ends() {
        // The first row up trades two entries for the "More" row.
        assert_eq!(dragged_nav_inline(5, -36.0, 36.0), 3);
        assert_eq!(dragged_nav_inline(5, -80.0, 36.0), 2);
        assert_eq!(dragged_nav_inline(5, -10.0, 36.0), 5);
        assert_eq!(dragged_nav_inline(1, 72.0, 36.0), 3);
        assert_eq!(dragged_nav_inline(3, 36.0, 36.0), NAV_INLINE_MAX);
        assert_eq!(dragged_nav_inline(0, 36.0, 36.0), 1);
        assert_eq!(dragged_nav_inline(2, -500.0, 36.0), 0);
        assert_eq!(dragged_nav_inline(2, 500.0, 36.0), NAV_INLINE_MAX);
        assert_eq!(dragged_nav_inline(2, 40.0, 0.0), 2);
    }

    #[test]
    fn a_drag_back_to_the_window_default_follows_the_window_again() {
        assert_eq!(auto_nav_inline(900.0), NAV_INLINE_MAX);
        assert_eq!(auto_nav_inline(820.0), 1);
        assert_eq!(auto_nav_inline(640.0), 0);
        assert_eq!(settle_nav_inline(NAV_INLINE_MAX, 900.0), None);
        assert_eq!(settle_nav_inline(3, 900.0), Some(3));
        assert_eq!(settle_nav_inline(0, 900.0), Some(0));
        assert_eq!(settle_nav_inline(1, 720.0), None);
        assert_eq!(
            settle_nav_inline(NAV_INLINE_MAX, 720.0),
            Some(NAV_INLINE_MAX)
        );
    }
}

/// `slot` is the entry's 1-based place among the tiered entries. A dragged
/// count below it sends the entry to the "More" flyout (`.nav-out`).
fn nav_entry_button(
    locale: RwSignal<Locale>,
    entry: NavEntry,
    slot: Option<usize>,
    nav_inline: RwSignal<Option<usize>>,
) -> impl IntoView {
    let (icon, label_key, tier, active, on_click) = entry;
    let out = move || {
        slot.is_some_and(|slot| {
            nav_inline
                .get()
                .is_some_and(|count| count != 0 && slot > count)
        })
    };
    view! {
        <button class=format!("side-btn {tier}") class:active=move || active.get()
            class:nav-out=out
            aria-current=move || active.get().then_some("page")
            title=move || t(locale.get(), label_key)
            on:click=move |ev| on_click.call(ev)>
            {compose_icon(icon)}
            <span class="side-btn-label">{move || t(locale.get(), label_key)}</span>
        </button>
    }
}

fn nav_entry_buttons<const N: usize>(
    locale: RwSignal<Locale>,
    entries: [NavEntry; N],
    nav_inline: RwSignal<Option<usize>>,
) -> impl IntoView {
    let mut tiered = 0;
    entries
        .into_iter()
        .map(|entry| {
            let slot = entry.2.starts_with("nav-tier-").then(|| {
                tiered += 1;
                tiered
            });
            debug_assert!(tiered <= NAV_INLINE_MAX);
            nav_entry_button(locale, entry, slot, nav_inline)
        })
        .collect_view()
}

#[derive(Clone, Copy)]
pub(super) struct SidebarState {
    pub(super) locale: RwSignal<Locale>,
    pub(super) show_sidebar: RwSignal<bool>,
    pub(super) sidebar_w: RwSignal<f64>,
    pub(super) show_proj_menu: RwSignal<bool>,
    pub(super) show_projects: RwSignal<bool>,
    pub(super) demo_mode: RwSignal<bool>,
    pub(super) project_info: RwSignal<Option<ProjectInfo>>,
    pub(super) proj_list: RwSignal<Vec<ProjectSummary>>,
    pub(super) sessions: RwSignal<Vec<SessionInfo>>,
    pub(super) explorations: RwSignal<Vec<ExplorationSummary>>,
    pub(super) folders: RwSignal<Vec<FolderInfo>>,
    pub(super) drag_session: RwSignal<Option<String>>,
    pub(super) drop_target: RwSignal<Option<String>>,
    pub(super) active_session: RwSignal<Option<String>>,
    pub(super) running: RwSignal<HashSet<String>>,
    /// Sessions blocked on a tool-approval / permission card (#327).
    pub(super) attention: RwSignal<HashSet<String>>,
    /// Sessions the backend reports as blocked on an approval (every
    /// project). Needs-you rows outside this and `attention` are unread
    /// finished replies, labelled "New reply".
    pub(super) awaiting_sessions: RwSignal<HashSet<String>>,
    /// All saved sessions needing attention, including replies outside the
    /// sidebar's loaded history page. Shared with the topbar inbox.
    pub(super) inbox_sessions: RwSignal<Vec<SessionSearchInfo>>,
    pub(super) rename_session_input: RwSignal<String>,
    pub(super) rename_session_target: RwSignal<Option<(String, String)>>,
    pub(super) collapsed_folders: RwSignal<HashSet<String>>,
    pub(super) folder_modal_input: RwSignal<String>,
    pub(super) folder_modal: RwSignal<Option<FolderModal>>,
    pub(super) demos: RwSignal<Vec<DemoInfo>>,
    pub(super) session_history_cursor: RwSignal<Option<SessionCursor>>,
    pub(super) session_history_loading: RwSignal<bool>,
    /// A project switch emptied the lists and the new project's have not
    /// arrived yet; an empty sidebar is not "no conversations" until then.
    pub(super) project_lists_pending: RwSignal<bool>,
    /// Newer release surfaced by the auto-check → prompt card in the footer.
    pub(super) update_banner: RwSignal<Option<AvailableUpdate>>,
}

#[component]
pub(super) fn Sidebar(
    state: SidebarState,
    toggle_proj_menu: Callback<web_sys::MouseEvent>,
    open_proj_settings: Callback<web_sys::MouseEvent>,
    switch_project: Callback<String>,
    new_session: Callback<web_sys::MouseEvent>,
    open_search: Callback<web_sys::MouseEvent>,
    open_shelved: Callback<web_sys::MouseEvent>,
    new_folder: Callback<web_sys::MouseEvent>,
    open_uploads: Callback<web_sys::MouseEvent>,
    uploads_open: Signal<bool>,
    open_research_graph: Callback<web_sys::MouseEvent>,
    research_journey_open: ReadSignal<bool>,
    open_memos: Callback<web_sys::MouseEvent>,
    memos_open: Signal<bool>,
    open_publication_workspace: Callback<web_sys::MouseEvent>,
    publication_open: ReadSignal<bool>,
    open_library: Callback<web_sys::MouseEvent>,
    load_demo: Callback<DemoInfo>,
    open_demo_actions: Callback<(web_sys::MouseEvent, String, String)>,
    load_session: Callback<String>,
    open_exploration: Callback<Exploration>,
    open_exploration_actions: Callback<(web_sys::MouseEvent, String, String)>,
    load_older_sessions: Callback<()>,
    move_sessions_to: Callback<(Vec<String>, Option<String>)>,
    delete_sessions: Callback<Vec<String>>,
    reorder_folders: Callback<Vec<String>>,
    open_session_actions: Callback<(
        web_sys::MouseEvent,
        String,
        String,
        bool,
        bool,
        bool,
        bool,
        bool,
    )>,
    open_folder_actions: Callback<(web_sys::MouseEvent, String, String)>,
    open_capabilities: Callback<web_sys::MouseEvent>,
    open_settings: Callback<web_sys::MouseEvent>,
    open_issue_report: Callback<web_sys::MouseEvent>,
    open_update: Callback<web_sys::MouseEvent>,
    on_sidebar_resize_start: Callback<web_sys::MouseEvent>,
) -> impl IntoView {
    let SidebarState {
        locale,
        show_sidebar,
        sidebar_w,
        show_proj_menu,
        show_projects,
        demo_mode,
        project_info,
        proj_list,
        sessions,
        explorations,
        folders,
        drag_session,
        drop_target,
        active_session,
        running,
        attention,
        awaiting_sessions,
        inbox_sessions,
        rename_session_input,
        rename_session_target,
        collapsed_folders,
        folder_modal_input,
        folder_modal,
        demos,
        session_history_cursor,
        session_history_loading,
        project_lists_pending,
        update_banner,
    } = state;
    // The conversation a click just asked for. Its row lights up at once,
    // one frame before the transcript is swapped: with a long conversation
    // cached, that swap is tens to hundreds of milliseconds of rendering, and
    // doing it inside the click left the sidebar showing no response at all.
    let pending_open = create_rw_signal(None::<String>);
    let open_session_after_paint = {
        let load_session = load_session.clone();
        Callback::new(move |id: String| {
            if active_session.get_untracked().as_deref() == Some(id.as_str()) {
                pending_open.set(None);
                load_session.call(id);
                return;
            }
            pending_open.set(Some(id.clone()));
            let load_session = load_session.clone();
            request_animation_frame(move || {
                // The frame that shows the highlight is being produced now;
                // run the swap in the task after it.
                set_timeout(
                    move || {
                        // A later click owns the selection.
                        if pending_open.get_untracked().as_deref() != Some(id.as_str()) {
                            return;
                        }
                        load_session.call(id);
                        pending_open.set(None);
                    },
                    std::time::Duration::ZERO,
                );
            });
        })
    };
    let load_older_sessions_button = load_older_sessions.clone();
    let bulk_move_sessions = move_sessions_to.clone();
    let bulk_delete_sessions = delete_sessions.clone();

    // Sidebar-local view state (persisted to localStorage; nothing else reads it,
    // so it stays out of the shared SidebarState). Sort is client-side over the
    // sessions already loaded; group is a pure render toggle over existing data.
    let sort_by = create_rw_signal(load_view_pref(
        "wisp-session-sort",
        "newest",
        &["newest", "name"],
    ));
    let group_by = create_rw_signal(load_view_pref(
        "wisp-session-group",
        "folder",
        &["folder", "date", "none"],
    ));
    let nav_inline = create_rw_signal(parse_nav_inline_pref(&load_view_pref(
        SIDEBAR_NAV_FOLD_PREF_KEY,
        "auto",
        &NAV_INLINE_PREFS,
    )));
    let nav_folded = create_memo(move |_| nav_inline.get() == Some(0));
    let nav_sized = create_memo(move |_| nav_inline.get().is_some_and(|count| count != 0));
    // A drag of the bar under the nav: the pointer's start y, the inline count
    // it started from, and the height of one nav row.
    let nav_drag = create_rw_signal::<Option<(f64, usize, f64)>>(None);
    // Which groups are collapsed is kept per project, so a project reopens the
    // way it was left rather than with every group expanded. A switch clears
    // the set first; this restores it once the target project is known.
    let project_id = create_memo(move |_| {
        project_info.with(|project| project.as_ref().map(|project| project.id.clone()))
    });
    create_effect(move |_| {
        if let Some(id) = project_id.get() {
            collapsed_folders.set(load_collapsed_folders(&id));
        }
    });
    let sort_menu_open = create_rw_signal(false);
    // Nested explorations / branches / subagents fold under their parent. A nest is
    // open while its family is in use; a manual toggle (keyed by parent id) overrides that.
    let nest_choice = create_rw_signal(HashMap::<String, bool>::new());
    let selecting_sessions = create_rw_signal(false);
    let needs_you_only = create_rw_signal(false);
    create_effect(move |_| {
        project_info.track();
        needs_you_only.set(false);
    });
    let attention_rows = create_memo(move |_| {
        let Some(project) = project_info.get() else {
            return Vec::new();
        };
        let mut rows: Vec<_> = inbox_sessions
            .get()
            .into_iter()
            .filter(|session| session.project_id == project.id)
            .collect();
        // Live approval events arrive before the saved inbox refresh. Include
        // those immediately without counting a session twice.
        let live = attention.get();
        for session in sessions.get() {
            if live.contains(&session.id) && !rows.iter().any(|row| row.id == session.id) {
                rows.push(SessionSearchInfo {
                    id: session.id,
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    title: session.title,
                    ts: session.ts,
                    activity_at: session.ts,
                    status: "needs_you".into(),
                    shelved: false,
                });
            }
        }
        rows
    });
    let session_attention = create_memo(move |_| {
        attention_rows.with(|rows| {
            rows.iter()
                .map(|row| row.id.clone())
                .collect::<HashSet<_>>()
        })
    });
    // Needs-you rows not blocked on an approval are finished replies nobody
    // has opened yet: they read "New reply", not "Needs you".
    let awaits_approval = move |id: &str| {
        attention.with(|ids| ids.contains(id)) || awaiting_sessions.with(|ids| ids.contains(id))
    };
    let selected_sessions = create_rw_signal::<HashSet<String>>(HashSet::new());
    // The last row clicked while selecting; a Shift-click extends from it.
    let select_anchor = create_rw_signal::<Option<String>>(None);
    let bulk_move_open = create_rw_signal(false);
    // The group being dragged to a new slot, with its index in `folders`.
    let drag_folder = create_rw_signal::<Option<(String, usize)>>(None);
    let new_session_shortcut = if is_mac() { "⌘N" } else { "Ctrl+N" };
    let search_shortcut = if is_mac() { "⌘K" } else { "Ctrl+K" };
    create_effect(move |_| {
        let available: HashSet<String> = sessions.get().into_iter().map(|s| s.id).collect();
        // Only notify when a ticked conversation is really gone: session updates arrive
        // while replies stream, and each notify would rebuild the selection UI.
        if selected_sessions.with_untracked(|selected| selected.iter().any(|id| !available.contains(id))) {
            selected_sessions.update(|selected| selected.retain(|id| available.contains(id)));
        }
    });
    let selected_count = create_memo(move |_| selected_sessions.with(HashSet::len));
    let has_selection = create_memo(move |_| selected_count.get() != 0);
    // The Move button leaves with the last tick, so its menu goes with it.
    create_effect(move |_| {
        if !has_selection.get() && bulk_move_open.get_untracked() {
            bulk_move_open.set(false);
        }
    });
    window_capture_escape(move || {
        // Only one of the two head menus is ever open.
        if !sort_menu_open.get_untracked() && !bulk_move_open.get_untracked() {
            return false;
        }
        sort_menu_open.set(false);
        bulk_move_open.set(false);
        true
    });
    // Short windows fold the tail of the nav into a "More" flyout instead of
    // scrolling it. Holds the flyout's viewport (left, top) while open.
    let nav_more_at = create_rw_signal::<Option<(f64, f64)>>(None);
    window_capture_escape(move || {
        if nav_more_at.get_untracked().is_none() {
            return false;
        }
        nav_more_at.set(None);
        true
    });
    let never = Signal::derive(|| false);
    let nav_entries: [NavEntry; 6] = [
        (
            "folder-plus",
            "sidebar.new_folder",
            // An action on the session list, not a place: the list header
            // carries it. The compact rail hides that header, so the rail
            // keeps this entry.
            "nav-rail-only",
            never,
            new_folder,
        ),
        (
            "upload",
            "sidebar.uploads",
            "nav-tier-2",
            uploads_open,
            open_uploads,
        ),
        (
            "research-trail",
            "sidebar.graph",
            "nav-tier-1",
            research_journey_open.into(),
            open_research_graph,
        ),
        (
            "notebook",
            "sidebar.memos",
            "nav-tier-1",
            memos_open,
            open_memos,
        ),
        (
            "book",
            "sidebar.publication",
            "nav-tier-1",
            publication_open.into(),
            open_publication_workspace,
        ),
        ("star", "sidebar.library", "nav-tier-1", never, open_library),
    ];

    view! {
        <aside class="sidebar" class:collapsed=move || !show_sidebar.get()
            // A project page covers the conversation, so the nav entry is the
            // one current place and the conversation row steps back.
            class:page-open=move || research_journey_open.get() || publication_open.get()
            style=move || format!("--sidebar-width:{}px", sidebar_w.get())>
            <div class="sidebar-head">
                <button class="side-back" title=move || t(locale.get(), "sidebar.back_projects")
                    aria-label=move || t(locale.get(), "sidebar.back_projects")
                    on:click=move |_| { show_proj_menu.set(false); demo_mode.set(false); show_projects.set(true); }>
                    {compose_icon("arrow-left")}
                </button>
                <button class="proj-switch" class:active=move || show_proj_menu.get()
                    disabled=move || demo_mode.get()
                    title=move || if demo_mode.get() { t(locale.get(), "projects.example").to_string() } else { project_info.get().map(|p| p.name.clone()).unwrap_or_else(|| t(locale.get(), "projects.opening").into()) }
                    on:click=move |ev| toggle_proj_menu.call(ev)>
                    <span class="proj-name">{move || if demo_mode.get() { t(locale.get(), "projects.example").to_string() } else { project_info.get().map(|p| p.name.clone()).unwrap_or_else(|| t(locale.get(), "projects.opening").into()) }}</span>
                </button>
                <button class="icon-btn" title=move || t(locale.get(), "sidebar.collapse") on:click=move |_| show_sidebar.set(false)>{compose_icon("chevron-left")}</button>
            </div>
            {move || (show_proj_menu.get() && !demo_mode.get()).then(|| view! {
                <div class="proj-menu-backdrop" on:click=move |_| show_proj_menu.set(false)></div>
                <div class="proj-menu">
                    <button type="button" class="proj-menu-item" on:click=move |ev| open_proj_settings.call(ev)>
                        {compose_icon("gear")}
                        {move || t(locale.get(), "proj_menu.settings")}
                    </button>
                    <div class="proj-menu-sep"></div>
                    <div class="proj-menu-list">
                        {move || {
                            let active_id = project_info.get().map(|p| p.id.clone()).unwrap_or_default();
                            let dm = demo_mode.get();
                            proj_list.get().into_iter().map(|p| {
                                let is_active = !dm && p.id == active_id;
                                let pid = p.id.clone();
                                let desc = p.description.clone();
                                view! {
                                    <button type="button" class="proj-menu-row" class:active=is_active
                                        on:click=move |_| switch_project.call(pid.clone())>
                                        <span class="pm-text">
                                            <span class="pm-name">{p.name.clone()}</span>
                                            {(!desc.trim().is_empty()).then(|| view! { <span class="pm-desc">{desc.clone()}</span> })}
                                        </span>
                                        {is_active.then(|| view! { <span class="pm-check">{compose_icon("check")}</span> })}
                                    </button>
                                }
                            }).collect_view()
                        }}
                    </div>
                </div>
            })}
            {move || (!demo_mode.get()).then(|| {
                // Fresh per render: this closure rebuilds the nav whenever demo_mode is set.
                let nav_more_ref = create_node_ref::<html::Button>();
                let nav_ref = create_node_ref::<html::Nav>();
                view! {
                    <nav class="nav" class:folded=move || nav_folded.get()
                        class:sized=move || nav_sized.get() node_ref=nav_ref>
                        <button class="side-btn primary" title=move || t(locale.get(), "sidebar.new_session")
                            aria-label=move || t(locale.get(), "sidebar.new_session")
                            on:click=move |ev| new_session.call(ev)>
                            {compose_icon("plus")}
                            <span class="side-btn-label">{move || t(locale.get(), "sidebar.new_session")}</span>
                            <kbd class="side-shortcut" aria-hidden="true">{new_session_shortcut}</kbd>
                        </button>
                        <button class="side-btn" title=move || t(locale.get(), "sidebar.search_sessions")
                            aria-label=move || t(locale.get(), "sidebar.search_sessions")
                            on:click=move |ev| open_search.call(ev)>
                            {compose_icon("search")}
                            <span class="side-btn-label">{move || t(locale.get(), "sidebar.search")}</span>
                            <kbd class="side-shortcut" aria-hidden="true">{search_shortcut}</kbd>
                        </button>
                        {nav_entry_buttons(locale, nav_entries, nav_inline)}
                        <button type="button" class="side-btn nav-more"
                            class:open=move || nav_more_at.get().is_some()
                            aria-haspopup="menu"
                            aria-expanded=move || nav_more_at.get().is_some().to_string()
                            title=move || t(locale.get(), "sidebar.more")
                            aria-label=move || t(locale.get(), "sidebar.more")
                            node_ref=nav_more_ref
                            // While open, the backdrop covers this button and closes the menu.
                            on:click=move |_| if let Some(el) = nav_more_ref.get_untracked() {
                                let rect = el.get_bounding_client_rect();
                                nav_more_at.set(Some((rect.right() + 6.0, rect.top())));
                            }>
                            {compose_icon("circle-ellipsis")}
                            <span class="side-btn-label">{move || t(locale.get(), "sidebar.more")}</span>
                            <span class="nav-more-caret" aria-hidden="true">{compose_icon("chevron-right")}</span>
                        </button>
                    </nav>
                    // The rule either side of the fold button drags: the nav grows or
                    // shrinks one row at a time, trading entries with "More".
                    <div class="nav-fold-bar" class:folded=move || nav_folded.get()
                        data-testid="sidebar-nav-resize"
                        title=move || t(locale.get(), "sidebar.nav_resize")
                        on:mousedown=move |ev: web_sys::MouseEvent| {
                            use wasm_bindgen::JsCast;
                            let on_button = ev
                                .target()
                                .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                                .is_some_and(|el| el.closest(".nav-fold-btn").ok().flatten().is_some());
                            if on_button || ev.button() != 0 {
                                return;
                            }
                            ev.prevent_default();
                            nav_more_at.set(None);
                            // The first two rows are always shown, so their spacing is one row.
                            let step = nav_ref
                                .get_untracked()
                                .and_then(|nav| {
                                    let first = nav.first_element_child()?;
                                    let second = first.next_element_sibling()?;
                                    let step = second.get_bounding_client_rect().top()
                                        - first.get_bounding_client_rect().top();
                                    (step > 0.0).then_some(step)
                                })
                                .unwrap_or(36.0);
                            let start = nav_inline
                                .get_untracked()
                                .unwrap_or_else(|| auto_nav_inline(window_height()));
                            nav_drag.set(Some((ev.client_y() as f64, start, step)));
                        }>
                        <button type="button" class="nav-fold-btn"
                            data-testid="sidebar-nav-fold"
                            aria-expanded=move || (!nav_folded.get()).to_string()
                            title=move || t(
                                locale.get(),
                                if nav_folded.get() {
                                    "sidebar.nav_expand"
                                } else {
                                    "sidebar.nav_collapse"
                                },
                            )
                            aria-label=move || t(
                                locale.get(),
                                if nav_folded.get() {
                                    "sidebar.nav_expand"
                                } else {
                                    "sidebar.nav_collapse"
                                },
                            )
                            on:click=move |_| {
                                nav_more_at.set(None);
                                // Unfolding goes back to following the window height.
                                let next = if nav_folded.get_untracked() { None } else { Some(0) };
                                nav_inline.set(next);
                                save_view_pref(
                                    SIDEBAR_NAV_FOLD_PREF_KEY,
                                    &nav_inline_pref_value(next),
                                );
                            }>
                            {move || compose_icon(if nav_folded.get() {
                                "chevron-down"
                            } else {
                                "chevron-up"
                            })}
                        </button>
                    </div>
                }
            })}
            {move || (!demo_mode.get()).then(|| {
                let loc = locale.get();
                let group_opts = [("none", "sidebar.group_none"), ("folder", "sidebar.group_folder"), ("date", "sidebar.group_date")];
                let sort_opts = [("newest", "sidebar.sort_newest"), ("name", "sidebar.sort_name")];
                view! {
                    <div class="side-sessions-head">
                        // Selecting swaps the header for tick-all + count and a Done button
                        // in place, so the list below never shifts. The actions live in the
                        // bar under the list, where they appear only once something is ticked.
                        {move || if selecting_sessions.get() {
                            let count = selected_sessions.get().len();
                            let all_selected = count > 0 && count == sessions.get().len();
                            let any_selected = count != 0;
                            let checked = if all_selected { "true" } else if any_selected { "mixed" } else { "false" };
                            view! {
                                <button type="button" class="side-bulk-all" role="checkbox"
                                    class:has-selection=any_selected
                                    aria-checked=checked
                                    aria-label=t(loc, "sidebar.select_all")
                                    title=t(loc, if all_selected { "sidebar.clear_selection" } else { "sidebar.select_all" })
                                    on:click=move |_| {
                                        select_anchor.set(None);
                                        if all_selected {
                                            selected_sessions.set(HashSet::new());
                                        } else {
                                            selected_sessions.set(sessions.get_untracked().into_iter().map(|s| s.id).collect());
                                        }
                                    }>
                                    <span class="session-select-mark" class:on=any_selected aria-hidden="true">
                                        {compose_icon(if any_selected && !all_selected { "minus" } else { "check" })}
                                    </span>
                                    <span>{if count == 0 {
                                        t(loc, "sidebar.select_all").to_string()
                                    } else {
                                        tf(loc, "sidebar.selected_n", &[("n", &count.to_string())])
                                    }}</span>
                                </button>
                                <div class="side-sessions-head-actions">
                                    <button type="button" class="side-select-btn side-select-done"
                                        data-testid="bulk-select-done"
                                        on:click=move |_| {
                                            selecting_sessions.set(false);
                                            selected_sessions.set(HashSet::new());
                                            select_anchor.set(None);
                                            bulk_move_open.set(false);
                                        }>
                                        {t(loc, "sidebar.selection_done")}
                                    </button>
                                </div>
                            }.into_view()
                        } else {
                            view! {
                                <span class="side-sessions-title">{t(loc, "sidebar.sessions")}</span>
                                <div class="side-sessions-head-actions">
                                    <button type="button" class="side-select-btn"
                                        disabled=move || sessions.get().is_empty()
                                        title=t(loc, "sidebar.select_hint")
                                        on:click=move |_| {
                                            needs_you_only.set(false);
                                            selecting_sessions.set(true);
                                            selected_sessions.set(HashSet::new());
                                            select_anchor.set(None);
                                            sort_menu_open.set(false);
                                        }>
                                        {t(loc, "sidebar.select_sessions")}
                                    </button>
                                    <button type="button" class="icon-btn side-new-folder-btn"
                                        data-testid="sidebar-new-folder"
                                        title=move || t(locale.get(), "sidebar.new_folder")
                                        aria-label=move || t(locale.get(), "sidebar.new_folder")
                                        on:click=move |ev| { sort_menu_open.set(false); new_folder.call(ev); }>
                                        {compose_icon("folder-plus")}
                                    </button>
                                    <button type="button" class="icon-btn side-shelved-btn"
                                        title=move || t(locale.get(), "session.shelved")
                                        aria-label=move || t(locale.get(), "session.shelved")
                                        on:click=move |ev| { sort_menu_open.set(false); open_shelved.call(ev); }>
                                        {compose_icon("eye-off")}
                                    </button>
                                    <button type="button" class="icon-btn side-sort-btn"
                                        class:active=move || sort_menu_open.get()
                                        title=move || t(locale.get(), "sidebar.sort_group")
                                        aria-label=move || t(locale.get(), "sidebar.sort_group")
                                        on:click=move |ev: web_sys::MouseEvent| {
                                            ev.stop_propagation();
                                            sort_menu_open.update(|v| *v = !*v);
                                        }>
                                        {compose_icon("adjustments")}
                                    </button>
                                </div>
                            }.into_view()
                        }}
                        {move || sort_menu_open.get().then(|| view! {
                            <div class="side-sort-backdrop" on:click=move |_| sort_menu_open.set(false)></div>
                            <div class="side-sort-menu" role="menu" on:click=|ev: web_sys::MouseEvent| ev.stop_propagation()>
                                <div class="side-sort-label">{t(loc, "sidebar.group_by")}</div>
                                <div class="side-sort-opts">
                                    {group_opts.into_iter().map(|(val, key)| view! {
                                        <button type="button" class="side-sort-opt"
                                            class:active=move || group_by.get().as_str() == val
                                            on:click=move |_| { group_by.set(val.into()); save_view_pref("wisp-session-group", val); sort_menu_open.set(false); }>
                                            <span>{t(loc, key)}</span>
                                            <span class="side-sort-check" class:on=move || group_by.get().as_str() == val>{compose_icon("check")}</span>
                                        </button>
                                    }).collect_view()}
                                </div>
                                <div class="side-sort-sep"></div>
                                <div class="side-sort-label">{t(loc, "sidebar.sort_by")}</div>
                                <div class="side-sort-opts">
                                    {sort_opts.into_iter().map(|(val, key)| view! {
                                        <button type="button" class="side-sort-opt"
                                            class:active=move || sort_by.get().as_str() == val
                                            on:click=move |_| { sort_by.set(val.into()); save_view_pref("wisp-session-sort", val); sort_menu_open.set(false); }>
                                            <span>{t(loc, key)}</span>
                                            <span class="side-sort-check" class:on=move || sort_by.get().as_str() == val>{compose_icon("check")}</span>
                                        </button>
                                    }).collect_view()}
                                </div>
                            </div>
                        })}
                    </div>
                }
            })}
            {move || (!demo_mode.get() && !selecting_sessions.get()
                && (!attention_rows.get().is_empty() || needs_you_only.get())).then(|| view! {
                <div class="side-session-filters" role="group" aria-label=move || t(locale.get(), "sidebar.sessions")>
                    <button type="button" data-testid="sidebar-all-sessions"
                        aria-pressed=move || (!needs_you_only.get()).to_string()
                        on:click=move |_| needs_you_only.set(false)>
                        {move || t(locale.get(), "sidebar.all_sessions")}
                    </button>
                    <button type="button" data-testid="sidebar-needs-you"
                        aria-pressed=move || needs_you_only.get().to_string()
                        title=move || t(locale.get(), "sess_status.needs_you_hint")
                        on:click=move |_| needs_you_only.set(true)>
                        {compose_icon("circle-alert")}
                        {move || tf(locale.get(), "sess_status.needs_you_n", &[("n", &attention_rows.get().len().to_string())])}
                    </button>
                </div>
            })}
            <div class="side-list" class:selecting=move || selecting_sessions.get()>
                {move || {
                    let loc = locale.get();
                    // Demo ("Example project") mode: the session list shows the bundled
                    // demos; clicking one renders its read-only transcript via load_demo.
                    if demo_mode.get() {
                        return demos.get().into_iter().map(|d| {
                            let d_click = d.clone();
                            let d_menu = d.clone();
                            let d_actions = d.clone();
                            let open_demo = open_demo_actions.clone();
                            let open_demo_btn = open_demo_actions.clone();
                            view! {
                                <div class="side-item-wrap">
                                    <button class="side-item ses" data-demo-id=d.id.clone() title=d.title.clone()
                                        on:click=move |_| load_demo.call(d_click.clone())
                                        on:contextmenu=move |ev: web_sys::MouseEvent| {
                                            ev.prevent_default();
                                            ev.stop_propagation();
                                            open_demo.call((ev, d_menu.id.clone(), d_menu.title.clone()));
                                        }>
                                        <span class="dot"></span>
                                        <span class="ses-title">{d.title.clone()}</span>
                                    </button>
                                    <button type="button" class="session-actions"
                                        title=move || t(locale.get(), "demo.actions")
                                        aria-label=move || t(locale.get(), "demo.actions")
                                        on:click=move |ev: web_sys::MouseEvent| {
                                            ev.prevent_default();
                                            ev.stop_propagation();
                                            open_demo_btn.call((ev, d_actions.id.clone(), d_actions.title.clone()));
                                        }>{compose_icon("more")}</button>
                                </div>
                            }
                        }).collect_view();
                    }
                    if needs_you_only.get() {
                        let pending = attention_rows.get();
                        if pending.is_empty() {
                            return view! { <div class="side-hint">{t(loc, "inbox.empty")}</div> }.into_view();
                        }
                        // A flat inbox makes old, nested and folded-away sessions
                        // reachable without changing the saved grouping choices.
                        return pending.into_iter().map(|session| {
                            let id = session.id.clone();
                            let active_id = id.clone();
                            let title = if session.title.trim().is_empty() {
                                t(loc, "sidebar.untitled").to_string()
                            } else {
                                session.title
                            };
                            let new_reply = !awaits_approval(&id);
                            let (label_key, label_class) =
                                attention_label(SessionStatusKind::NeedsYou, new_reply);
                            let reason = t(loc, attention_reason_key(!new_reply));
                            view! {
                                <button type="button" class="side-item side-attention-item"
                                    class:new-reply=new_reply
                                    data-testid="sidebar-attention-session" data-session-id=session.id
                                    class:active=move || active_session.get().as_deref() == Some(active_id.as_str())
                                    title=format!("{} · {}", title, reason)
                                    on:click=move |_| load_session.call(id.clone())>
                                    <span class="side-attention-icon" aria-hidden="true">{compose_icon("circle-alert")}</span>
                                    <span class="ses-title">{title}</span>
                                    <span class=format!("ses-status-label {label_class}")>{t(loc, label_key)}</span>
                                </button>
                            }
                        }).collect_view();
                    }
                    let mut list = sessions.get();
                    let exploration_rows = explorations.get();
                    let folder_list = folders.get();
                    if list.is_empty() && folder_list.is_empty() {
                        // Read only here, so the arriving list is one render.
                        if project_lists_pending.get() {
                            return ().into_view();
                        }
                        return view! { <div class="side-hint">{t(loc, "sidebar.no_sessions")}</div> }.into_view();
                    }
                    // Sort applies to the sessions already loaded into the sidebar;
                    // "load older" pages are appended and re-sorted on the next render.
                    // ponytail: no server-side sort — the loaded set is rarely large
                    // enough for client-side ordering to feel wrong; revisit if it is.
                    if sort_by.get() == "name" {
                        list.sort_by(|a, b| a.title.trim().to_lowercase().cmp(&b.title.trim().to_lowercase()));
                    }
                    // "newest" keeps the backend's latest-activity-first order.
                    // Pinned sessions are pulled out of whatever grouping is active
                    // and shown in one block at the very top. The backend guarantees
                    // they arrive on the first page even when older than the window.
                    let pinned: Vec<SessionInfo> =
                        list.iter().filter(|s| s.pinned).cloned().collect();
                    if !pinned.is_empty() {
                        list.retain(|s| !s.pinned);
                    }
                    // Branch sessions (#531) are lifted out of the flat list and drawn
                    // nested under the session they were forked from, in whatever group
                    // that session lands in.
                    let branch_family_ids = list
                        .iter()
                        .filter_map(|session| {
                            session.branched_from.as_ref().map(|source| {
                                [source.clone(), session.id.clone()]
                            })
                        })
                        .flatten()
                        .collect::<HashSet<_>>();
                    let exploration_source_ids = exploration_rows
                        .iter()
                        .map(|row| row.source_frame_id.clone())
                        .collect::<HashSet<_>>();
                    let (list, branch_kids) = nest_branch_sessions(&list);
                    let group = group_by.get();
                    // Whether any folder exists — used to keep the "ungrouped" drop
                    // zone available (so a session can be dragged out of a folder) without
                    // reading drag_session here, which would rebuild the whole list mid-drag.
                    let has_folders = !folder_list.is_empty();
                    // `nest` is the parent-only disclosure control drawn over the status slot.
                    let row = move |s: &SessionInfo, nest: Option<View>| {
                        let is_branch = s.branch_state.is_some();
                        let is_subagent = s.dispatched_from.is_some();
                        // Nested rows carry their kind in the status slot instead of a group header.
                        let kind = if is_subagent {
                            Some(("bot", t(loc, "subagent.group")))
                        } else if is_branch {
                            Some(("branch", t(loc, "branch.group")))
                        } else {
                            None
                        };
                        let kind_label = kind.as_ref().map(|(_, label)| label.to_string());
                        let has_branch_family = branch_family_ids.contains(&s.id);
                        let has_exploration_round = exploration_source_ids.contains(&s.id);
                        let id = s.id.clone();
                        let id_active = id.clone();
                        let id_attr = id.clone();
                        let id_running = id.clone();
                        let id_status = id.clone();
                        let session_status = Signal::derive(move || {
                            if session_attention.with(|ids| ids.contains(&id_status)) {
                                Some(SessionStatusKind::NeedsYou)
                            } else if running.with(|ids| ids.contains(&id_status)) {
                                Some(SessionStatusKind::Running)
                            } else {
                                None
                            }
                        });
                        let id_reply = id.clone();
                        let new_reply = Signal::derive(move || {
                            session_status.get() == Some(SessionStatusKind::NeedsYou)
                                && !awaits_approval(&id_reply)
                        });
                        let id_drag = id.clone();
                        let id_dragcls = id.clone();
                        let id_selected = id.clone();
                        let id_pressed = id.clone();
                        let id_select_click = id.clone();
                        let title = if s.title.trim().is_empty() {
                            t(loc, "sidebar.untitled").into()
                        } else if is_branch {
                            s.title.strip_prefix("Branch: ").unwrap_or(&s.title).to_string()
                        } else {
                            s.title.clone()
                        };
                        let title_attr = title.clone();
                        let title_tooltip = title.clone();
                        // The compact rail hides titles; the initial keeps rows tellable apart.
                        let initial: String = title.chars().next().into_iter().flat_map(char::to_uppercase).collect();
                        let id_click = id.clone();
                        let id_key = id.clone();
                        let id_rename = id.clone();
                        let title_rename = title.clone();
                        let id_actions = id.clone();
                        let title_actions = title.clone();
                        let show_actions = open_session_actions.clone();
                        let pinned = s.pinned;
                        let stale_prompt = s.stale_prompt;
                        let branch_merged = matches!(
                            s.branch_state.as_deref(),
                            Some("merged" | "orphaned")
                        );
                        view! {
                            <div class="side-item-wrap">
                                <button type="button" class="side-item ses"
                                    class:pinned=pinned
                                    class:branch-session=is_branch
                                    title=move || session_status.get().map_or_else(
                                        || title_tooltip.clone(),
                                        |status| format!("{} · {}", title_tooltip, t(locale.get(), attention_label(status, new_reply.get()).0)),
                                    )
                                    aria-description=kind_label
                                    class:active=move || {
                                        pending_open
                                            .get()
                                            .or_else(|| active_session.get())
                                            .as_deref()
                                            == Some(id_active.as_str())
                                    }
                                    class:running=move || running.get().contains(&id_running)
                                    class:attention=move || session_status.get() == Some(SessionStatusKind::NeedsYou)
                                    class:new-reply=move || new_reply.get()
                                    class:dragging=move || drag_session.get().as_deref() == Some(id_dragcls.as_str())
                                    class:selecting=move || selecting_sessions.get()
                                    class:selected=move || selected_sessions.get().contains(&id_selected)
                                    attr:aria-pressed=move || selecting_sessions.get().then(|| {
                                        selected_sessions.get().contains(&id_pressed).to_string()
                                    })
                                    attr:draggable=move || if selecting_sessions.get() { "false" } else { "true" }
                                    data-session-id=id_attr
                                    data-session-title=title_attr
                                    data-session-pinned=if pinned { "true" } else { "false" }
                                    data-session-stale=if stale_prompt { "true" } else { "false" }
                                    data-session-branch=if is_branch { "true" } else { "false" }
                                    data-session-subagent=if is_subagent { "true" } else { "false" }
                                    data-session-family=if has_branch_family { "true" } else { "false" }
                                    data-exploration-round=if has_exploration_round { "true" } else { "false" }
                                    data-branch-merged=if branch_merged { "true" } else { "false" }
                                    on:click=move |ev: web_sys::MouseEvent| {
                                        if selecting_sessions.get_untracked() {
                                            let id = id_select_click.clone();
                                            // Shift extends from the last clicked row: the whole run
                                            // takes the state this row toggles to.
                                            let range = ev.shift_key()
                                                .then(|| select_anchor.get_untracked())
                                                .flatten()
                                                .and_then(|anchor| selection_range(&visible_session_ids(), &anchor, &id));
                                            selected_sessions.update(|selected| {
                                                let on = !selected.contains(&id);
                                                for row in range.unwrap_or_else(|| vec![id.clone()]) {
                                                    if on {
                                                        selected.insert(row);
                                                    } else {
                                                        selected.remove(&row);
                                                    }
                                                }
                                            });
                                            select_anchor.set(Some(id));
                                        } else {
                                            open_session_after_paint.call(id_key.clone());
                                        }
                                    }
                                    on:dblclick=move |ev: web_sys::MouseEvent| {
                                        if selecting_sessions.get_untracked() {
                                            return;
                                        }
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        rename_session_input.set(title_rename.clone());
                                        rename_session_target.set(Some((id_rename.clone(), title_rename.clone())));
                                    }
                                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                                        if !selecting_sessions.get_untracked() && (ev.key() == "Enter" || ev.key() == " ") {
                                            ev.prevent_default();
                                            open_session_after_paint.call(id_click.clone());
                                        }
                                    }
                                    on:dragstart=move |ev: web_sys::DragEvent| {
                                        if selecting_sessions.get_untracked() {
                                            ev.prevent_default();
                                            return;
                                        }
                                        start_conversation_drag(&ev, &id_drag);
                                        drag_session.set(Some(id_drag.clone()));
                                    }
                                    on:dragend=move |_| {
                                        drag_session.set(None);
                                        drop_target.set(None);
                                    }>
                                    <span class="session-select-mark" aria-hidden="true">{compose_icon("check")}</span>
                                    <span class="ses-status" aria-hidden="true">
                                        <span class="ses-live" title=move || t(locale.get(), "sess_status.running")>
                                            {compose_icon("loader")}
                                        </span>
                                        <span class="ses-attention" title=move || t(locale.get(), attention_label(SessionStatusKind::NeedsYou, new_reply.get()).0)>
                                            {compose_icon("circle-alert")}
                                        </span>
                                        {kind.map(|(icon, label)| view! {
                                            <span class="session-branch-icon" title=label>{compose_icon(icon)}</span>
                                        })}
                                    </span>
                                    <span class="ses-initial" aria-hidden="true">{initial}</span>
                                    <span class="ses-title">{title}</span>
                                    {move || session_status.get().map(|status| {
                                        let (key, class) = attention_label(status, new_reply.get());
                                        view! {
                                            <span class=format!("ses-status-label {class}")>
                                                {t(locale.get(), key)}
                                            </span>
                                        }
                                    })}
                                </button>
                                {nest}
                                <button type="button" class="session-actions"
                                    class:selection-hidden=move || selecting_sessions.get()
                                    disabled=move || selecting_sessions.get()
                                    title=move || t(locale.get(), "session.actions")
                                    aria-label=move || t(locale.get(), "session.actions")
                                    on:click=move |ev: web_sys::MouseEvent| {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        show_actions.call((ev, id_actions.clone(), title_actions.clone(), pinned, is_branch, branch_merged, has_exploration_round, stale_prompt));
                                    }>{compose_icon("more")}</button>
                            </div>
                        }.into_view()
                    };
                    let exploration_groups = exploration_rows.into_iter().fold(
                        HashMap::<String, Vec<ExplorationSummary>>::new(),
                        |mut groups, row| {
                            groups.entry(row.source_frame_id.clone()).or_default().push(row);
                            groups
                        },
                    );
                    let exploration_item = move |summary: &ExplorationSummary| {
                        let exploration = summary.exploration.clone();
                        let exploration_for_open = exploration.clone();
                        let exploration_id_for_actions = exploration.id.clone();
                        let exploration_status_for_actions = exploration.status.clone();
                        let frame_id = exploration.frame_id.clone();
                        let title = exploration.name.clone();
                        let status_key = match exploration.status.as_str() {
                            "active" => "exploration.status_active",
                            "promoting" => "exploration.status_promoting",
                            "creating" => "exploration.status_creating",
                            _ => "exploration.status_failed",
                        };
                        let isolation_key = if summary.isolation_is_full() {
                            "exploration.isolation_full"
                        } else {
                            "exploration.isolation_partial"
                        };
                        let open = open_exploration.clone();
                        view! {
                            <button type="button" class="side-exploration"
                                class:active=move || active_session.get().as_deref() == Some(frame_id.as_str())
                                data-exploration-id=exploration.id.clone()
                                data-exploration-status=exploration.status.clone()
                                title=title.clone()
                                on:contextmenu=move |ev: web_sys::MouseEvent| {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    open_exploration_actions.call((
                                        ev,
                                        exploration_id_for_actions.clone(),
                                        exploration_status_for_actions.clone(),
                                    ));
                                }
                                on:click=move |_| open.call(exploration_for_open.clone())>
                                <span class="exploration-kind-icon" aria-hidden="true">{compose_icon("flask")}</span>
                                <span class="side-exploration-copy">
                                    <span class="side-exploration-title">{title}</span>
                                    <span class="side-exploration-meta">
                                        <span>{t(loc, status_key)}</span>
                                        <span>" · "</span>
                                        <span>{t(loc, isolation_key)}</span>
                                    </span>
                                </span>
                            </button>
                        }.into_view()
                    };
                    let make = move |s: &SessionInfo| {
                        // Subagents (#1061) nest like branches, listed after them.
                        let (subagent_kids, kids): (Vec<SessionInfo>, Vec<SessionInfo>) = branch_kids
                            .get(&s.id)
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .partition(|kid| kid.dispatched_from.is_some());
                        let exploration_kids = exploration_groups.get(&s.id).cloned().unwrap_or_default();
                        if kids.is_empty() && subagent_kids.is_empty() && exploration_kids.is_empty() {
                            return row(s, None);
                        }
                        let count = kids.len() + subagent_kids.len() + exploration_kids.len();
                        let parent_id = s.id.clone();
                        let kid_ids: Vec<String> = kids
                            .iter()
                            .chain(&subagent_kids)
                            .map(|kid| kid.id.clone())
                            .chain(exploration_kids.iter().map(|kid| kid.exploration.frame_id.clone()))
                            .collect();
                        // Read inside its own closures only, so a toggle or a session switch
                        // restyles this nest without rebuilding the whole list.
                        let expanded = {
                            let parent_id = parent_id.clone();
                            Signal::derive(move || {
                                nest_choice.with(|choice| choice.get(&parent_id).copied()).unwrap_or_else(|| {
                                    active_session.with(|active| running.with(|running| session_attention.with(|attention| {
                                        nest_in_use(&parent_id, &kid_ids, active.as_deref(), running, attention)
                                    })))
                                })
                            })
                        };
                        let toggle_label = move || {
                            t(loc, if expanded.get() { "sidebar.nest_collapse" } else { "sidebar.nest_expand" })
                        };
                        let toggle = view! {
                            <button type="button" class="side-nest-toggle"
                                class:collapsed=move || !expanded.get()
                                data-testid="sidebar-nest-toggle"
                                aria-expanded=move || expanded.get().to_string()
                                title=toggle_label
                                aria-label=toggle_label
                                on:click=move |ev: web_sys::MouseEvent| {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let open = !expanded.get_untracked();
                                    nest_choice.update(|choice| {
                                        choice.insert(parent_id.clone(), open);
                                    });
                                }>
                                {compose_icon("chevron-down")}
                            </button>
                            <span class="side-nest-count" aria-hidden="true">{count}</span>
                        }.into_view();
                        let parent = row(s, Some(toggle));
                        view! {
                            <div class="side-nest-group" class:collapsed=move || !expanded.get()>
                                {parent}
                                <div class="side-nest" data-testid="sidebar-nest">
                                    {(!exploration_kids.is_empty()).then(|| view! {
                                        <div class="side-nest-items" data-testid="sidebar-explorations">
                                            {exploration_kids.iter().map(&exploration_item).collect_view()}
                                        </div>
                                    })}
                                    {(!kids.is_empty()).then(|| view! {
                                        <div class="side-nest-items" data-testid="sidebar-branches">
                                            {kids.iter().map(|kid| row(kid, None)).collect_view()}
                                        </div>
                                    })}
                                    {(!subagent_kids.is_empty()).then(|| view! {
                                        <div class="side-nest-items" data-testid="sidebar-subagents">
                                            {subagent_kids.iter().map(|kid| row(kid, None)).collect_view()}
                                        </div>
                                    })}
                                </div>
                            </div>
                        }.into_view()
                    };
                    let pinned_view = (!pinned.is_empty()).then(|| view! {
                        <div class="side-group-title">{t(loc, "sidebar.pinned")}</div>
                        {pinned.iter().map(&make).collect_view()}
                    });
                    // "None": one flat, sorted list, no folder blocks or date headers.
                    if group == "none" {
                        return view! { {pinned_view}{list.iter().map(&make).collect_view()} }.into_view();
                    }
                    // "Date": folders hidden, every session bucketed by date. Folder
                    // membership stays in the DB — switch to "Folders" to drag/reassign.
                    if group == "date" {
                        let (today, earlier) = bucket_sessions_by_date(&list);
                        return view! {
                            {pinned_view}
                            {(!today.is_empty()).then(|| view! {
                                <div class="side-group-title">{t(loc, "sidebar.today")}</div>
                                {today.iter().map(&make).collect_view()}
                            })}
                            {(!earlier.is_empty()).then(|| view! {
                                <div class="side-group-title">{t(loc, "sidebar.earlier")}</div>
                                {earlier.iter().map(&make).collect_view()}
                            })}
                        }.into_view();
                    }
                    // "Folders" (default): folder blocks + ungrouped sessions by date.
                    let ungrouped: Vec<SessionInfo> = list.iter()
                        .filter(|s| s.folder_id.is_none())
                        .cloned()
                        .collect();
                    let (today, earlier) = bucket_sessions_by_date(&ungrouped);
                    let move_to = move_sessions_to.clone();
                    let folder_views = folder_list.into_iter().enumerate().map(|(idx, f)| {
                        let fid = f.id.clone();
                        let fid_toggle = fid.clone();
                        let fid_drop = fid.clone();
                        let fid_target = format!("folder:{fid_drop}");
                        let reorder_before = format!("before:{fid}");
                        let reorder_after = format!("after:{fid}");
                        // A session hovers the group to move into it; another group
                        // hovers it to take its slot, landing on the side it came from.
                        let hover = {
                            let fid = fid.clone();
                            let (into, before, after) = (fid_target.clone(), reorder_before.clone(), reorder_after.clone());
                            move |ev: web_sys::DragEvent| {
                                let target = match drag_folder.get_untracked() {
                                    Some((src, _)) if src == fid => None,
                                    Some((_, from)) if from > idx => Some(before.clone()),
                                    Some(_) => Some(after.clone()),
                                    None => Some(into.clone()),
                                };
                                if target.is_some() {
                                    allow_drop(&ev);
                                }
                                if drop_target.get_untracked() != target {
                                    drop_target.set(target);
                                }
                            }
                        };
                        let hover_enter = hover.clone();
                        let reorder = reorder_folders;
                        let fid_drag = fid.clone();
                        let fid_dragcls = fid.clone();
                        let fname = if f.name.trim().is_empty() {
                            t(loc, "folder.untitled").into()
                        } else {
                            f.name.clone()
                        };
                        let fname_attr = fname.clone();
                        let collapsed = collapsed_folders.get().contains(&fid_toggle);
                        let in_folder: Vec<SessionInfo> = list.iter()
                            .filter(|s| s.folder_id.as_deref() == Some(fid.as_str()))
                            .cloned()
                            .collect();
                        let fid_target_cls = fid_target.clone();
                        let fid_rename = fid.clone();
                        let folder_ids: Vec<String> = in_folder.iter().map(|s| s.id.clone()).collect();
                        let folder_total = folder_ids.len();
                        // How many of this group's own rows are ticked; nested rows are picked one by one.
                        let folder_selected = {
                            let ids = folder_ids.clone();
                            Signal::derive(move || {
                                let selected = selected_sessions.get();
                                ids.iter().filter(|id| selected.contains(*id)).count()
                            })
                        };
                        let folder_any = move || folder_selected.get() != 0;
                        let folder_checked = move || match folder_selected.get() {
                            0 => "false",
                            n if n == folder_total => "true",
                            _ => "mixed",
                        };
                        let fname_rename = fname.clone();
                        let fid_actions = fid.clone();
                        let fname_actions = fname.clone();
                        let show_folder_actions = open_folder_actions.clone();
                        view! {
                            <div class="side-folder-wrap"
                                class:drop-target=move || drop_target.get().as_deref() == Some(fid_target_cls.as_str())
                                class:reorder-before=move || drop_target.get().as_deref() == Some(reorder_before.as_str())
                                class:reorder-after=move || drop_target.get().as_deref() == Some(reorder_after.as_str())
                                data-folder-id=fid.clone()
                                on:dragenter=hover_enter
                                on:dragover=hover
                                on:drop=move |ev: web_sys::DragEvent| {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let dragged_folder = drag_folder.get_untracked();
                                    drag_folder.set(None);
                                    let sid = drag_session_id(&ev, drag_session.get_untracked());
                                    drag_session.set(None);
                                    drop_target.set(None);
                                    if let Some((src, _)) = dragged_folder {
                                        let mut ids: Vec<String> = folders.get_untracked().into_iter().map(|f| f.id).collect();
                                        let from = ids.iter().position(|id| *id == src);
                                        let to = ids.iter().position(|id| *id == fid_drop);
                                        if let (Some(from), Some(to)) = (from, to) {
                                            if from != to {
                                                // Remove-then-insert at the target's old index, like the
                                                // right-pane tab strip: after it going down, before it going up.
                                                let moved = ids.remove(from);
                                                ids.insert(to, moved);
                                                reorder.call(ids);
                                            }
                                        }
                                    } else if let Some(id) = sid {
                                        move_to.call((vec![id], Some(fid_drop.clone())));
                                    }
                                }>
                                <div class="side-folder"
                                    class:dragging=move || drag_folder.get().is_some_and(|(id, _)| id == fid_dragcls)
                                    class:selecting=move || selecting_sessions.get()
                                    class:selected=move || folder_total != 0 && folder_selected.get() == folder_total
                                    attr:draggable=move || if selecting_sessions.get() { "false" } else { "true" }
                                    title=fname_attr.clone()
                                    data-folder-id=fid.clone()
                                    data-folder-name=fname_attr
                                    on:dragstart=move |ev: web_sys::DragEvent| {
                                        if selecting_sessions.get_untracked() {
                                            ev.prevent_default();
                                            return;
                                        }
                                        start_folder_drag(&ev, &fid_drag);
                                        drag_folder.set(Some((fid_drag.clone(), idx)));
                                    }
                                    on:dragend=move |_| {
                                        drag_folder.set(None);
                                        drop_target.set(None);
                                    }
                                    on:click=move |_| {
                                        collapsed_folders.update(|set| {
                                            if set.contains(&fid_toggle) { set.remove(&fid_toggle); }
                                            else { set.insert(fid_toggle.clone()); }
                                        });
                                        if let Some(project) = project_id.get_untracked() {
                                            let existing: Vec<String> = folders
                                                .with_untracked(|list| list.iter().map(|f| f.id.clone()).collect());
                                            collapsed_folders.with_untracked(|set| {
                                                save_collapsed_folders(&project, set, &existing)
                                            });
                                        }
                                    }
                                    on:dblclick=move |ev: web_sys::MouseEvent| {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        folder_modal_input.set(fname_rename.clone());
                                        folder_modal.set(Some(FolderModal::Rename(fid_rename.clone())));
                                    }>
                                    // While selecting, the group's tick box leads the row so every tick
                                    // box in the list shares one column; caret and icon keep the hierarchy.
                                    <button type="button" class="session-select-mark" role="checkbox"
                                        class:on=folder_any
                                        aria-checked=folder_checked
                                        aria-label=move || t(locale.get(), "sidebar.select_all")
                                        disabled=folder_total == 0
                                        on:dblclick=|ev: web_sys::MouseEvent| ev.stop_propagation()
                                        on:click=move |ev: web_sys::MouseEvent| {
                                            ev.stop_propagation();
                                            select_anchor.set(None);
                                            selected_sessions.update(|selected| {
                                                if folder_ids.iter().all(|id| selected.contains(id)) {
                                                    for id in &folder_ids {
                                                        selected.remove(id);
                                                    }
                                                } else {
                                                    selected.extend(folder_ids.iter().cloned());
                                                }
                                            });
                                        }>
                                        {move || compose_icon(if (1..folder_total).contains(&folder_selected.get()) { "minus" } else { "check" })}
                                    </button>
                                    <span class="side-folder-caret" class:collapsed=collapsed>{compose_icon("chevron-down")}</span>
                                    {compose_icon("folder")}
                                    <span class="side-folder-name">{fname}</span>
                                    // Selecting shows how much of the group is ticked, e.g. 3/6.
                                    <span class="side-folder-count" data-testid="folder-count"
                                        class:partial=move || selecting_sessions.get() && folder_selected.get() != 0>
                                        {move || match folder_selected.get() {
                                            n if n != 0 && selecting_sessions.get() => format!("{n}/{folder_total}"),
                                            _ => folder_total.to_string(),
                                        }}
                                    </span>
                                    <button type="button" class="folder-actions"
                                        title=move || t(locale.get(), "folder.actions")
                                        aria-label=move || t(locale.get(), "folder.actions")
                                        on:click=move |ev: web_sys::MouseEvent| {
                                            ev.prevent_default();
                                            ev.stop_propagation();
                                            show_folder_actions.call((ev, fid_actions.clone(), fname_actions.clone()));
                                        }>{compose_icon("more")}</button>
                                </div>
                                {(!collapsed).then(|| view! {
                                    <div class="side-folder-sessions">
                                        {in_folder.iter().map(&make).collect_view()}
                                    </div>
                                })}
                            </div>
                        }
                    }).collect_view();
                    // Groups reorder among themselves only: over the ungrouped zone a
                    // dragged group has no slot, so it just drops the insertion hint.
                    let hover_ungrouped = move |ev: web_sys::DragEvent| {
                        let target = drag_folder.get_untracked().is_none().then(|| "ungrouped".to_string());
                        if target.is_some() {
                            allow_drop(&ev);
                        }
                        if drop_target.get_untracked() != target {
                            drop_target.set(target);
                        }
                    };
                    view! {
                        {pinned_view}
                        {folder_views}
                        {( !ungrouped.is_empty() || has_folders ).then(|| view! {
                            <div class="side-ungrouped"
                                class:drop-target=move || drop_target.get().as_deref() == Some("ungrouped")
                                on:dragenter=hover_ungrouped
                                on:dragover=hover_ungrouped
                                on:drop=move |ev: web_sys::DragEvent| {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                    let sid = drag_session_id(&ev, drag_session.get());
                                    drag_session.set(None);
                                    drop_target.set(None);
                                    if let Some(id) = sid {
                                        move_to.call((vec![id], None));
                                    }
                                }>
                                {(!today.is_empty()).then(|| view! {
                                    <div class="side-group-title">{t(loc, "sidebar.today")}</div>
                                    {today.iter().map(&make).collect_view()}
                                })}
                                {(!earlier.is_empty()).then(|| view! {
                                    <div class="side-group-title">{t(loc, "sidebar.earlier")}</div>
                                    {earlier.iter().map(&make).collect_view()}
                                })}
                            </div>
                        })}
                    }.into_view()
                }}
            </div>
            {move || {
                let load_older = load_older_sessions_button.clone();
                (!demo_mode.get() && !needs_you_only.get() && session_history_cursor.get().is_some()).then(|| view! {
                    <button type="button" class="side-load-more"
                        disabled=move || session_history_loading.get()
                        on:click=move |_| load_older.call(())>
                        {move || t(locale.get(), if session_history_loading.get() { "loading" } else { "sidebar.load_older" })}
                    </button>
                })
            }}
            // While selecting, the bar under the list holds the bulk actions: a hint until
            // something is ticked, then labelled Move and Delete buttons — never disabled ones.
            {move || (!demo_mode.get() && selecting_sessions.get()).then(|| {
                let loc = locale.get();
                let move_selected = bulk_move_sessions.clone();
                let delete_selected = bulk_delete_sessions.clone();
                view! {
                    <div class="side-bulk-bar" role="toolbar" data-testid="bulk-bar"
                        aria-label=t(loc, "sidebar.bulk_actions")>
                        // Rebuilt only when the bar switches between hint and actions;
                        // the Delete label follows the count on its own.
                        {move || {
                            if !has_selection.get() {
                                return view! {
                                    <span class="side-bulk-hint" data-testid="bulk-hint">{t(loc, "sidebar.select_hint")}</span>
                                }.into_view();
                            }
                            let delete_selected = delete_selected.clone();
                            view! {
                                <button type="button" class="side-bulk-action"
                                    data-testid="bulk-move-sessions"
                                    class:active=move || bulk_move_open.get()
                                    aria-haspopup="menu"
                                    aria-expanded=move || bulk_move_open.get().to_string()
                                    title=t(loc, "sidebar.move_selected")
                                    on:click=move |ev: web_sys::MouseEvent| {
                                        ev.stop_propagation();
                                        bulk_move_open.update(|v| *v = !*v);
                                    }>
                                    {compose_icon("folder-move")}
                                    <span>{t(loc, "sidebar.bulk_move")}</span>
                                </button>
                                <button type="button" class="side-bulk-action danger"
                                    data-testid="bulk-delete-sessions"
                                    title=t(loc, "ctx.delete_session")
                                    on:click=move |_| {
                                        bulk_move_open.set(false);
                                        let ids: Vec<String> = selected_sessions.get_untracked().into_iter().collect();
                                        if !ids.is_empty() {
                                            delete_selected.call(ids);
                                        }
                                    }>
                                    {compose_icon("trash")}
                                    <span>{move || tf(loc, "sidebar.delete_selected_n", &[("n", &selected_count.get().to_string())])}</span>
                                </button>
                            }.into_view()
                        }}
                        {move || bulk_move_open.get().then(|| {
                            let move_selected = move_selected.clone();
                            let move_to = Callback::new(move |folder_id: Option<String>| {
                                let ids: Vec<String> = selected_sessions.get_untracked().into_iter().collect();
                                bulk_move_open.set(false);
                                if !ids.is_empty() {
                                    move_selected.call((ids, folder_id));
                                    selected_sessions.set(HashSet::new());
                                    select_anchor.set(None);
                                    selecting_sessions.set(false);
                                }
                            });
                            view! {
                                <div class="side-sort-backdrop" on:click=move |_| bulk_move_open.set(false)></div>
                                <div class="side-sort-menu side-bulk-move-menu" role="menu" data-testid="bulk-move-menu">
                                    <div class="side-sort-label">{t(loc, "sidebar.move_selected")}</div>
                                    <div class="side-sort-opts">
                                        <button type="button" class="side-sort-opt" role="menuitem" data-folder-id=""
                                            on:click=move |_| move_to.call(None)>
                                            <span>{t(loc, "ctx.move_to_ungrouped")}</span>
                                        </button>
                                        {folders.get().into_iter().map(|folder| {
                                            let name = if folder.name.trim().is_empty() {
                                                t(loc, "folder.untitled").to_string()
                                            } else {
                                                folder.name
                                            };
                                            let id = folder.id.clone();
                                            view! {
                                                <button type="button" class="side-sort-opt" role="menuitem"
                                                    data-folder-id=folder.id title=name.clone()
                                                    on:click=move |_| move_to.call(Some(id.clone()))>
                                                    <span>{name}</span>
                                                </button>
                                            }
                                        }).collect_view()}
                                    </div>
                                </div>
                            }
                        })}
                    </div>
                }
            })}
            {move || (!demo_mode.get()).then(|| view! {
                <div class="side-foot">
                    {move || update_banner.get().map(|u| view! {
                        <button type="button" class="update-card" data-testid="update-card"
                            title=move || t(locale.get(), "update_card.title")
                            on:click=move |ev| open_update.call(ev)>
                            <span class="update-card-icon" aria-hidden="true">{compose_icon("download")}</span>
                            <span class="update-card-text">
                                <span class="update-card-title">{move || t(locale.get(), "update_card.title")}</span>
                                <span class="update-card-ver">{format!("v{}", u.version)}</span>
                            </span>
                            <span class="update-card-arrow" aria-hidden="true">{compose_icon("arrow-right")}</span>
                        </button>
                    })}
                    {move || project_info.get().map(|p| {
                        let loc = locale.get();
                        view! {
                        <div class="proj-meta">
                            <span>{tf(loc, "sidebar.skills_meta", &[
                                ("skills", &p.skill_count.to_string()),
                                ("mcp", &p.mcp_server_count.to_string()),
                                ("mem", &p.memory_file_count.to_string()),
                            ])}</span>
                        </div>
                    }})}
                    // Footer actions are one row of icons; the label stays for screen readers
                    // and the tooltip names the action.
                    <div class="side-foot-actions">
                        <button class="side-btn" title=move || t(locale.get(), "sidebar.capabilities")
                            aria-label=move || t(locale.get(), "sidebar.capabilities")
                            on:click=move |ev| open_capabilities.call(ev)>
                            {compose_icon("grid")}
                            <span class="side-btn-label">{move || t(locale.get(), "sidebar.capabilities")}</span>
                        </button>
                        <button class="side-btn" data-testid="report-problem-entry" title=move || t(locale.get(), "issue_report.sidebar")
                            aria-label=move || t(locale.get(), "issue_report.sidebar")
                            on:click=move |ev| open_issue_report.call(ev)>
                            {compose_icon("chat")}
                            <span class="side-btn-label">{move || t(locale.get(), "issue_report.sidebar")}</span>
                        </button>
                        <button class="side-btn" title=move || t(locale.get(), "sidebar.settings")
                            aria-label=move || t(locale.get(), "sidebar.settings")
                            on:click=move |ev| open_settings.call(ev)>
                            {compose_icon("gear")}
                            <span class="side-btn-label">{move || t(locale.get(), "sidebar.settings")}</span>
                        </button>
                    </div>
                </div>
            })}
        </aside>
        // Outside the aside so the compact rail's `.sidebar .side-btn-label`
        // hiding does not reach the flyout's labels.
        {move || nav_more_at.get().map(|(left, top)| view! {
            <div class="nav-more-backdrop" on:click=move |_| nav_more_at.set(None)></div>
            <div class="nav-more-menu" class:folded=move || nav_folded.get()
                class:sized=move || nav_sized.get()
                role="menu" data-testid="sidebar-more-menu"
                style=format!("left:{left}px;top:{top}px")
                on:click=move |_| nav_more_at.set(None)>
                {nav_entry_buttons(locale, nav_entries, nav_inline)}
            </div>
        })}
        {move || nav_drag.get().map(|(start_y, start, step)| view! {
            <div class="drag-overlay drag-overlay-row"
                on:mousemove=move |ev: web_sys::MouseEvent| {
                    let count = dragged_nav_inline(start, ev.client_y() as f64 - start_y, step);
                    if nav_inline.get_untracked() != Some(count) {
                        nav_inline.set(Some(count));
                    }
                }
                on:mouseup=move |_| {
                    nav_drag.set(None);
                    let settled = nav_inline
                        .get_untracked()
                        .and_then(|count| settle_nav_inline(count, window_height()));
                    nav_inline.set(settled);
                    save_view_pref(SIDEBAR_NAV_FOLD_PREF_KEY, &nav_inline_pref_value(settled));
                }></div>
        })}
        {move || show_sidebar.get().then(|| view! {
            <div class="sidebar-resizer" on:mousedown=move |ev| on_sidebar_resize_start.call(ev)></div>
        })}
    }
}
