//! The sidebar's Uploads browser: every file the user attached and every
//! image they pasted into the current project, searchable by file name or by
//! the conversation it went into. Escape is owned by the app stack.

use crate::{
    artifact_kind_icon,
    bindings::invoke_checked,
    compose_icon,
    dto::*,
    event_target_value, format_message_datetime,
    i18n::{t, Locale},
    ime_composing, js_error_text, scroll_picker_item,
    text::{file_kind, format_bytes},
    AttachmentThumbnail,
};
use leptos::{leptos_dom::helpers::TimeoutHandle, *};
use serde_wasm_bindgen::to_value;
use std::{cell::Cell, rc::Rc, time::Duration};

/// Newest uploads fetched per query; the search narrows past this.
const UPLOADS_LIMIT: i64 = 200;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UploadFilter {
    All,
    Images,
    Files,
}

impl UploadFilter {
    const ALL: [UploadFilter; 3] = [UploadFilter::All, UploadFilter::Images, UploadFilter::Files];

    fn label(self) -> &'static str {
        match self {
            UploadFilter::All => "uploads.filter_all",
            UploadFilter::Images => "uploads.filter_images",
            UploadFilter::Files => "uploads.filter_files",
        }
    }
}

/// Preview kind of an upload: from its name, then its stored path, then its
/// MIME type (a pasted image always has an image extension, but an attached
/// file might not).
pub(crate) fn upload_kind(item: &ArtifactInfo) -> &'static str {
    file_kind(&item.name)
        .or_else(|| item.logical_path.as_deref().and_then(file_kind))
        .or_else(|| item.kind.starts_with("image/").then_some("image"))
        .unwrap_or("text")
}

pub(crate) fn upload_matches_filter(item: &ArtifactInfo, filter: UploadFilter) -> bool {
    let is_image = upload_kind(item) == "image";
    match filter {
        UploadFilter::All => true,
        UploadFilter::Images => is_image,
        UploadFilter::Files => !is_image,
    }
}

/// `(path, name, kind)` the artifact preview opens for one upload.
pub(crate) fn upload_preview_target(item: &ArtifactInfo) -> (String, String, String) {
    (
        format!("artifact:{}", item.id),
        item.name.clone(),
        upload_kind(item).to_string(),
    )
}

/// Workspace path the composer attaches for one upload: the same path its
/// original upload put on the message (`uploads/...`), so re-attaching an
/// upload and uploading it fresh produce the same chip.
pub(crate) fn upload_attachment_path(item: &ArtifactInfo) -> String {
    item.location
        .clone()
        .or_else(|| item.logical_path.clone())
        .unwrap_or_else(|| item.path.clone())
}

#[component]
pub(crate) fn UploadsModal(
    locale: RwSignal<Locale>,
    project_name: String,
    on_close: Callback<()>,
    on_open: Callback<(String, String, String)>,
    /// False while the composer cannot take attachments (archived or locked
    /// conversation, review in progress, an upload already running).
    can_attach: Signal<bool>,
    /// Paths already attached to the message being written.
    attached_paths: Signal<Vec<String>>,
    on_attach: Callback<String>,
) -> impl IntoView {
    let query = create_rw_signal(String::new());
    let filter = create_rw_signal(UploadFilter::All);
    let items = create_rw_signal(Vec::<ArtifactInfo>::new());
    let loading = create_rw_signal(true);
    let error = create_rw_signal(None::<String>);
    let active = create_rw_signal(0usize);
    let generation = Rc::new(Cell::new(0u64));
    let alive = Rc::new(Cell::new(true));
    let timer = Rc::new(Cell::new(None::<TimeoutHandle>));
    let cleanup_alive = alive.clone();
    let cleanup_timer = timer.clone();
    on_cleanup(move || {
        cleanup_alive.set(false);
        if let Some(timer) = cleanup_timer.take() {
            timer.clear();
        }
    });
    let fetch_generation = generation.clone();
    let fetch = Callback::new(move |()| {
        let ticket = fetch_generation.get();
        let generation = fetch_generation.clone();
        let alive = alive.clone();
        let args = to_value(&serde_json::json!({
            "query": query.get_untracked().trim(),
            "limit": UPLOADS_LIMIT,
        }))
        .unwrap();
        loading.set(true);
        error.set(None);
        spawn_local(async move {
            let result = invoke_checked("list_uploads", args)
                .await
                .map_err(js_error_text)
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<Vec<ArtifactInfo>>(value)
                        .map_err(|e| e.to_string())
                });
            if !alive.get() || ticket != generation.get() {
                return;
            }
            match result {
                Ok(rows) => items.set(rows),
                Err(message) => {
                    items.set(Vec::new());
                    error.set(Some(message));
                }
            }
            loading.set(false);
        });
    });
    // The first list loads at once; typing waits for a short pause.
    let first = Cell::new(true);
    create_effect(move |_| {
        query.track();
        generation.set(generation.get().wrapping_add(1));
        if let Some(timer) = timer.take() {
            timer.clear();
        }
        active.set(0);
        if first.replace(false) {
            fetch.call(());
            return;
        }
        loading.set(true);
        timer.set(set_timeout_with_handle(move || fetch.call(()), Duration::from_millis(200)).ok());
    });
    create_effect(move |_| {
        filter.track();
        active.set(0);
    });
    let shown = create_memo(move |_| {
        let filter = filter.get();
        items.with(|rows| {
            rows.iter()
                .filter(|item| upload_matches_filter(item, filter))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let open_item = move |item: &ArtifactInfo| on_open.call(upload_preview_target(item));
    let input = create_node_ref::<html::Input>();
    create_effect(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });
    view! {
        <div class="project-search-overlay uploads-overlay" on:click=move |_| on_close.call(())>
            <section class="project-search-dialog uploads-dialog" role="dialog" aria-modal="true"
                data-testid="uploads-modal"
                aria-label=move || t(locale.get(), "uploads.title") on:click=|ev| ev.stop_propagation()>
                <header>
                    <div>
                        <h2>{move || t(locale.get(), "uploads.title")}</h2>
                        <p>{project_name}</p>
                    </div>
                    <button type="button" class="icon-btn" aria-label=move || t(locale.get(), "uploads.close")
                        on:click=move |_| on_close.call(())>{compose_icon("close")}</button>
                </header>
                <div class="project-search-input">
                    {compose_icon("search")}
                    <input node_ref=input type="search" maxlength="256" autocomplete="off" spellcheck="false"
                        aria-label=move || t(locale.get(), "uploads.search")
                        placeholder=move || t(locale.get(), "uploads.search")
                        prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev))
                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                            if ime_composing(&ev) { return; }
                            let n = shown.with_untracked(Vec::len);
                            match ev.key().as_str() {
                                "ArrowDown" | "ArrowUp" if n > 0 => {
                                    ev.prevent_default();
                                    let step = if ev.key() == "ArrowDown" { 1 } else { n - 1 };
                                    let next = (active.get_untracked() + step) % n;
                                    active.set(next);
                                    scroll_picker_item(".uploads-row", next);
                                }
                                "Enter" if n > 0 => {
                                    ev.prevent_default();
                                    if let Some(item) = shown.with_untracked(|rows| rows.get(active.get_untracked()).cloned()) {
                                        open_item(&item);
                                    }
                                }
                                _ => {}
                            }
                        } />
                </div>
                <div class="uploads-toolbar">
                    <div class="library-filters uploads-filters" role="group"
                        aria-label=move || t(locale.get(), "uploads.filter")>
                        {UploadFilter::ALL.into_iter().map(|value| view! {
                            <button type="button" class:active=move || filter.get() == value
                                aria-pressed=move || (filter.get() == value).to_string()
                                on:click=move |_| filter.set(value)>
                                {move || t(locale.get(), value.label())}
                            </button>
                        }).collect_view()}
                    </div>
                    <span class="uploads-count" aria-live="polite">
                        {move || (!loading.get()).then(|| shown.with(Vec::len).to_string())}
                    </span>
                </div>
                <div class="uploads-list" aria-busy=move || loading.get().to_string()>
                    {move || shown.get().into_iter().enumerate().map(|(index, item)| {
                        let loc = locale.get_untracked();
                        let kind = upload_kind(&item);
                        let preview = if kind == "image" {
                            view! { <AttachmentThumbnail path=format!("artifact:{}", item.id) alt=item.name.clone() /> }.into_view()
                        } else {
                            view! { <span class="uploads-icon">{compose_icon(artifact_kind_icon(kind))}</span> }.into_view()
                        };
                        let session = item.session_title.clone().filter(|title| !title.trim().is_empty())
                            .unwrap_or_else(|| t(loc, "uploads.untitled_chat").to_string());
                        let size = item.size_bytes.filter(|n| *n >= 0).map(|n| format_bytes(n as u64));
                        let location = item.logical_path.clone().or_else(|| item.location.clone()).unwrap_or_default();
                        let selected = item.clone();
                        let attach_path = upload_attachment_path(&item);
                        let attached_path = attach_path.clone();
                        let attach_name = item.name.clone();
                        let is_attached = Signal::derive(move || {
                            attached_paths.with(|paths| paths.iter().any(|path| path == &attached_path))
                        });
                        let attach_label = move || {
                            let loc = locale.get();
                            if is_attached.get() {
                                t(loc, "uploads.attached")
                            } else if can_attach.get() {
                                t(loc, "uploads.attach")
                            } else {
                                t(loc, "uploads.attach_unavailable")
                            }
                        };
                        view! {
                            <div class="uploads-row" class:active=move || active.get() == index
                                data-upload-id=item.id.clone()
                                on:mousemove=move |_| active.set(index)>
                                <button type="button" class="uploads-open" title=location
                                    on:click=move |_| open_item(&selected)>
                                    <span class="uploads-preview">{preview}</span>
                                    <span class="uploads-text">
                                        <span class="uploads-name">{item.name.clone()}</span>
                                        <span class="uploads-meta">
                                            <span class="uploads-session">{session}</span>
                                            <time>{format_message_datetime(item.ts, loc)}</time>
                                            {size.map(|size| view! { <span>{size}</span> })}
                                        </span>
                                    </span>
                                </button>
                                <button type="button" class="uploads-attach"
                                    class:attached=move || is_attached.get()
                                    disabled=move || is_attached.get() || !can_attach.get()
                                    title=attach_label
                                    aria-label=move || format!("{}: {attach_name}", attach_label())
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        on_attach.call(attach_path.clone());
                                    }>
                                    {move || compose_icon(if is_attached.get() { "check" } else { "attach" })}
                                    <span>{move || if is_attached.get() {
                                        t(locale.get(), "uploads.attached")
                                    } else {
                                        t(locale.get(), "uploads.attach")
                                    }}</span>
                                </button>
                            </div>
                        }
                    }).collect_view()}
                </div>
                <div class="uploads-status" role="status" aria-live="polite">
                    {move || if let Some(message) = error.get() {
                        format!("{} {message}", t(locale.get(), "uploads.load_failed"))
                    } else if loading.get() && shown.with(Vec::is_empty) {
                        t(locale.get(), "uploads.loading").to_string()
                    } else if loading.get() || !shown.with(Vec::is_empty) {
                        String::new()
                    } else if items.with(Vec::is_empty) && query.get().trim().is_empty() {
                        t(locale.get(), "uploads.empty").to_string()
                    } else {
                        t(locale.get(), "uploads.no_match").to_string()
                    }}
                </div>
            </section>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(name: &str, mime: &str) -> ArtifactInfo {
        ArtifactInfo {
            id: format!("id-{name}"),
            name: name.into(),
            kind: mime.into(),
            path: format!("/project/uploads/{name}"),
            location: None,
            ts: 1,
            project_id: None,
            project_name: None,
            session_id: None,
            session_title: None,
            size_bytes: None,
            origin: Some("upload".into()),
            logical_path: Some(format!("uploads/{name}")),
            source_discarded: false,
        }
    }

    #[test]
    fn pasted_images_and_attached_files_split_by_filter() {
        let pasted = upload("pasted_image_20261207_1.png", "image/png");
        let table = upload("counts.csv", "text/csv");
        let unnamed = upload("scan", "image/jpeg");
        assert!(upload_matches_filter(&pasted, UploadFilter::Images));
        assert!(!upload_matches_filter(&pasted, UploadFilter::Files));
        assert!(upload_matches_filter(&table, UploadFilter::Files));
        assert!(!upload_matches_filter(&table, UploadFilter::Images));
        assert!(upload_matches_filter(&unnamed, UploadFilter::Images));
        for item in [&pasted, &table, &unnamed] {
            assert!(upload_matches_filter(item, UploadFilter::All));
        }
    }

    #[test]
    fn reattaching_an_upload_uses_its_workspace_path() {
        let mut item = upload("counts.csv", "text/csv");
        item.location = Some("uploads/counts.csv".into());
        assert_eq!(upload_attachment_path(&item), "uploads/counts.csv");
        item.location = None;
        assert_eq!(upload_attachment_path(&item), "uploads/counts.csv");
        item.logical_path = None;
        assert_eq!(upload_attachment_path(&item), "/project/uploads/counts.csv");
    }

    #[test]
    fn uploads_open_through_their_artifact_id_with_a_preview_kind() {
        assert_eq!(
            upload_preview_target(&upload("counts.csv", "text/csv")),
            (
                "artifact:id-counts.csv".to_string(),
                "counts.csv".to_string(),
                "csv".to_string()
            )
        );
        assert_eq!(
            upload_kind(&upload("notes", "application/octet-stream")),
            "text"
        );
    }
}
