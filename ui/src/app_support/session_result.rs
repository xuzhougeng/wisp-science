//! Result card of an imported Codex or Claude Code conversation: where it
//! ran, a digest the user can ask for, and the files it left on its host with
//! a choice of which to bring into the project.

use super::*;

/// Files the digest may annotate; the backend applies its own cap too.
const SUMMARY_FILES: usize = 150;

/// Rows offered for selection: the file exists and the project lacks this
/// version of it.
fn selectable(exists: bool, sync_state: &str) -> bool {
    exists && sync_state != "synced"
}

/// The listing without the state that syncing changes. Rows are built from
/// this, so copying a file updates its row in place instead of rebuilding the
/// list and losing the reading position.
fn without_sync_state(outputs: &ExternalSessionOutputs) -> ExternalSessionOutputs {
    let mut outputs = outputs.clone();
    for item in &mut outputs.items {
        item.sync_state.clear();
    }
    outputs
}

/// What a fresh listing proposes: deliverables the handoff asked for and
/// files the digest recommends. Everything else is the user's call, and large
/// files always are.
fn suggested(
    items: &[ExternalSessionOutput],
    summary: Option<&ExternalResultSummary>,
) -> HashSet<String> {
    items
        .iter()
        .filter(|item| {
            selectable(item.exists, &item.sync_state) && item.sync_state != "linked" && !item.large
        })
        .filter(|item| {
            item.origin == "expected"
                || summary.is_some_and(|summary| {
                    summary
                        .files
                        .iter()
                        .any(|file| file.keep && file.path == item.path)
                })
        })
        .map(|item| item.path.clone())
        .collect()
}

fn origin_key(origin: &str) -> &'static str {
    match origin {
        "expected" => "result.group_expected",
        "edited" => "result.group_edited",
        "changed" => "result.group_changed",
        _ => "result.group_later",
    }
}

fn status_key(status: &str) -> &'static str {
    match status {
        "done" => "result.status_done",
        "partial" => "result.status_partial",
        "failed" => "result.status_failed",
        _ => "result.status_unclear",
    }
}

fn scan_note_key(note: &str) -> Option<&'static str> {
    match note {
        "home" => Some("result.scan_home"),
        "missing" => Some("result.scan_missing"),
        "no_time" => Some("result.scan_no_time"),
        "failed" => Some("result.scan_failed"),
        _ => None,
    }
}

/// "Codex · gpu-server", or "Claude Code · Local".
fn source_label(result: &ExternalSessionResult, locale: Locale) -> String {
    let place = if result.context_id == "local" {
        t(locale, "codex.source_local")
    } else {
        result.context_label.clone()
    };
    format!("{} · {place}", result.provider_label)
}

async fn fetch_result(session_id: &str) -> Result<Option<ExternalSessionResult>, JsValue> {
    let args = to_value(&serde_json::json!({ "sessionId": session_id })).unwrap();
    let value = invoke_checked("external_session_result", args).await?;
    Ok(
        serde_wasm_bindgen::from_value::<Option<ExternalSessionResult>>(value)
            .ok()
            .flatten(),
    )
}

/// Strip above an imported conversation that says where it ran and opens its
/// result card. Nothing shows for any other conversation.
#[component]
pub(crate) fn SessionResultBanner(
    locale: RwSignal<Locale>,
    active_session: RwSignal<Option<String>>,
    open: RwSignal<Option<String>>,
) -> impl IntoView {
    let result = create_rw_signal(None::<ExternalSessionResult>);
    // Closing the card refetches, so a digest written there shows here.
    create_effect(move |_| {
        let card_open = open.with(Option::is_some);
        let session = active_session.get();
        // The strip sits in the chat thread, which re-follows its latest row
        // on every change: touch it only when there is something to change.
        if result.with_untracked(|result| {
            result
                .as_ref()
                .is_some_and(|result| Some(&result.session_id) != session.as_ref())
        }) {
            result.set(None);
        }
        let Some(session_id) = session.filter(|_| !card_open) else {
            return;
        };
        spawn_local(async move {
            let fetched = fetch_result(&session_id).await.ok().flatten();
            if active_session.try_get_untracked().flatten().as_ref() == Some(&session_id)
                && result.try_with_untracked(|shown| *shown != fetched) == Some(true)
            {
                result.set(fetched);
            }
        });
    });
    move || {
        result.get().map(|result| {
            let loc = locale.get();
            let session_id = result.session_id.clone();
            let detail = result
                .summary
                .as_ref()
                .map(|summary| summary.conclusion.clone())
                .filter(|text| !text.is_empty())
                .or_else(|| result.cwd.clone())
                .unwrap_or_default();
            view! {
                <section class="exploration-banner session-result-banner" data-testid="session-result-banner">
                    <div class="exploration-banner-copy">
                        <span class="exploration-banner-eyebrow">{t(loc, "result.banner")}</span>
                        <strong>{source_label(&result, loc)}</strong>
                        <span class="session-result-banner-detail" title=detail.clone()>{detail.clone()}</span>
                    </div>
                    <div class="exploration-banner-actions">
                        <button type="button" class="primary"
                            on:click=move |_| open.set(Some(session_id.clone()))>
                            {t(loc, "result.open")}
                        </button>
                    </div>
                </section>
            }
        })
    }
}

/// `open` holds the imported conversation's id; the app's Escape stack and
/// the import dialog share it.
#[component]
pub(crate) fn SessionResultModal(
    locale: RwSignal<Locale>,
    open: RwSignal<Option<String>>,
    active_session: RwSignal<Option<String>>,
    /// Files arrived in the project or were linked.
    on_synced: Callback<()>,
    open_session: Callback<String>,
) -> impl IntoView {
    let result = create_rw_signal(None::<ExternalSessionResult>);
    let outputs = create_rw_signal(None::<ExternalSessionOutputs>);
    let header_error = create_rw_signal(None::<String>);
    let files_error = create_rw_signal(None::<String>);
    let files_loading = create_rw_signal(false);
    let selected = create_rw_signal(HashSet::<String>::new());
    let summarizing = create_rw_signal(false);
    let summary_error = create_rw_signal(None::<String>);
    let sync_progress = create_rw_signal(None::<(usize, usize)>);
    let sync_failures = create_rw_signal(Vec::<ExternalOutputSyncFailure>::new());
    // A reply for an earlier listing, or for a card since reopened, is stale.
    let epoch = create_rw_signal(0_u64);

    let error_text =
        move |error: JsValue| localize_backend(locale.get_untracked(), &js_error_text(error));
    let current = move |session_id: &str, at: u64| {
        epoch.get_untracked() == at && open.get_untracked().as_deref() == Some(session_id)
    };

    let load_files = move |session_id: String| {
        epoch.update(|value| *value += 1);
        let at = epoch.get_untracked();
        files_loading.set(true);
        files_error.set(None);
        sync_failures.set(vec![]);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({ "sessionId": session_id })).unwrap();
            let reply = invoke_checked("list_external_session_outputs", args).await;
            if !current(&session_id, at) {
                return;
            }
            match reply {
                Ok(value) => {
                    let listed = serde_wasm_bindgen::from_value::<ExternalSessionOutputs>(value)
                        .unwrap_or_default();
                    selected.set(result.with_untracked(|result| {
                        suggested(
                            &listed.items,
                            result.as_ref().and_then(|result| result.summary.as_ref()),
                        )
                    }));
                    outputs.set(Some(listed));
                }
                Err(error) => files_error.set(Some(error_text(error))),
            }
            files_loading.set(false);
        });
    };

    create_effect(move |_| {
        let Some(session_id) = open.get() else {
            return;
        };
        result.set(None);
        outputs.set(None);
        header_error.set(None);
        summary_error.set(None);
        selected.set(HashSet::new());
        spawn_local(async move {
            let fetched = fetch_result(&session_id).await;
            if open.get_untracked().as_deref() != Some(session_id.as_str()) {
                return;
            }
            match fetched {
                // The header first: the listing's suggestions need the digest.
                Ok(Some(fetched)) => {
                    result.set(Some(fetched));
                    load_files(session_id);
                }
                Ok(None) => {
                    header_error.set(Some(t(locale.get_untracked(), "result.not_imported")))
                }
                Err(error) => header_error.set(Some(error_text(error))),
            }
        });
    });

    let summarize = move |_| {
        let Some(session_id) = open.get_untracked() else {
            return;
        };
        if summarizing.get_untracked() {
            return;
        }
        let files = outputs.with_untracked(|outputs| {
            outputs
                .iter()
                .flat_map(|outputs| &outputs.items)
                .filter(|item| item.exists)
                .take(SUMMARY_FILES)
                .map(|item| item.path.clone())
                .collect::<Vec<_>>()
        });
        summarizing.set(true);
        summary_error.set(None);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({
                "sessionId": session_id.clone(),
                "files": files,
            }))
            .unwrap();
            let reply = invoke_checked("summarize_external_session", args).await;
            summarizing.set(false);
            if open.get_untracked().as_deref() != Some(session_id.as_str()) {
                return;
            }
            match reply.map(serde_wasm_bindgen::from_value::<ExternalSessionResult>) {
                Ok(Ok(updated)) => {
                    let more = outputs.with_untracked(|outputs| {
                        outputs
                            .as_ref()
                            .map(|outputs| suggested(&outputs.items, updated.summary.as_ref()))
                            .unwrap_or_default()
                    });
                    // Add to what the user already ticked, never untick.
                    selected.update(|paths| paths.extend(more));
                    result.set(Some(updated));
                }
                Ok(Err(error)) => summary_error.set(Some(error.to_string())),
                Err(error) => summary_error.set(Some(error_text(error))),
            }
        });
    };

    let sync = move |link: bool| {
        let Some(session_id) = open.get_untracked() else {
            return;
        };
        if sync_progress.get_untracked().is_some() {
            return;
        }
        let paths = selected.with_untracked(|selected| {
            outputs.with_untracked(|outputs| {
                outputs
                    .iter()
                    .flat_map(|outputs| &outputs.items)
                    .filter(|item| selected.contains(&item.path))
                    .map(|item| item.path.clone())
                    .collect::<Vec<_>>()
            })
        });
        if paths.is_empty() {
            return;
        }
        let total = paths.len();
        sync_progress.set(Some((0, total)));
        sync_failures.set(vec![]);
        spawn_local(async move {
            let mut done = 0;
            let mut failures = Vec::new();
            for (index, path) in paths.into_iter().enumerate() {
                let args = to_value(&serde_json::json!({
                    "sessionId": session_id.clone(),
                    "paths": [path.clone()],
                    "link": link,
                }))
                .unwrap();
                let reply = match invoke_checked("sync_external_session_outputs", args).await {
                    Ok(value) => serde_wasm_bindgen::from_value::<ExternalOutputSyncSummary>(value)
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error_text(error)),
                };
                let failure =
                    match reply {
                        Ok(summary) => summary.failed.into_iter().next().map(|failure| {
                            localize_backend(locale.get_untracked(), &failure.error)
                        }),
                        Err(error) => Some(error),
                    };
                match failure {
                    Some(error) => failures.push(ExternalOutputSyncFailure { path, error }),
                    None => {
                        done += 1;
                        if open.get_untracked().as_deref() == Some(session_id.as_str()) {
                            selected.update(|paths| {
                                paths.remove(&path);
                            });
                            outputs.update(|outputs| {
                                for item in outputs.iter_mut().flat_map(|o| &mut o.items) {
                                    if item.path == path {
                                        item.sync_state =
                                            if link { "linked" } else { "synced" }.into();
                                    }
                                }
                            });
                        }
                    }
                }
                sync_progress.set(Some((index + 1, total)));
            }
            sync_progress.set(None);
            let loc = locale.get_untracked();
            let count = done.to_string();
            if failures.is_empty() {
                show_toast(&tf(
                    loc,
                    if link {
                        "result.linked_n"
                    } else {
                        "result.synced_n"
                    },
                    &[("n", &count)],
                ));
            } else {
                show_warning_toast(&tf(
                    loc,
                    "result.synced_failed",
                    &[("n", &count), ("f", &failures.len().to_string())],
                ));
            }
            if open.get_untracked().as_deref() == Some(session_id.as_str()) {
                sync_failures.set(failures);
            }
            if done > 0 {
                on_synced.call(());
            }
        });
    };

    let summary_view = move || {
        let loc = locale.get();
        let summary = result.with(|result| result.as_ref().and_then(|r| r.summary.clone()));
        let stale = result.with(|result| result.as_ref().is_some_and(|r| r.summary_stale));
        let list = |key: &'static str, items: Vec<String>| {
            (!items.is_empty()).then(|| {
                view! {
                    <h4>{t(loc, key)}</h4>
                    <ul>{items.into_iter().map(|item| view! { <li>{item}</li> }).collect_view()}</ul>
                }
            })
        };
        let action_key = if summary.is_some() {
            "result.summarize_again"
        } else {
            "result.summarize"
        };
        view! {
            <section class="session-result-summary" data-testid="session-result-summary">
                {match summary {
                    Some(summary) => view! {
                        <div class="session-result-goal">
                            <span class="session-result-status" data-status=summary.status.clone()>
                                {t(loc, status_key(&summary.status))}
                            </span>
                            <strong>{summary.goal}</strong>
                        </div>
                        <p>{summary.conclusion}</p>
                        {list("result.steps", summary.steps)}
                        {list("result.unfinished", summary.unfinished)}
                        <p class="session-result-note">
                            {tf(loc, "result.summary_by", &[("model", &summary.model)])}
                            {summary.truncated.then(|| t(loc, "result.summary_truncated"))}
                        </p>
                        {stale.then(|| view! {
                            <p class="session-result-note warn">{t(loc, "result.summary_stale")}</p>
                        })}
                    }.into_view(),
                    None => view! {
                        <p class="session-result-note">{t(loc, "result.summary_hint")}</p>
                    }.into_view(),
                }}
                {move || summary_error.get().map(|error| view! {
                    <p class="session-result-error" role="alert">{error}</p>
                })}
                <button type="button" class="btn-ghost"
                    disabled=move || summarizing.get() || files_loading.get()
                    on:click=summarize>
                    {compose_icon("sparkles")}
                    <span>{move || t(locale.get(), if summarizing.get() { "result.summarizing" } else { action_key })}</span>
                </button>
            </section>
        }
    };

    let listing =
        create_memo(move |_| outputs.with(|outputs| outputs.as_ref().map(without_sync_state)));
    let sync_states = create_memo(move |_| {
        outputs.with(|outputs| {
            outputs
                .iter()
                .flat_map(|outputs| &outputs.items)
                .map(|item| (item.path.clone(), item.sync_state.clone()))
                .collect::<HashMap<_, _>>()
        })
    });
    let files_view = move || {
        let loc = locale.get();
        if files_loading.get() {
            return view! { <div class="side-hint">{t(loc, "result.files_loading")}</div> }
                .into_view();
        }
        if let Some(error) = files_error.get() {
            return view! { <p class="session-result-error" role="alert">{error}</p> }.into_view();
        }
        let Some(listed) = listing.get() else {
            return ().into_view();
        };
        let notes = result.with(|result| {
            result
                .as_ref()
                .and_then(|result| result.summary.as_ref())
                .map(|summary| {
                    summary
                        .files
                        .iter()
                        .map(|file| (file.path.clone(), file.note.clone()))
                        .collect::<HashMap<_, _>>()
                })
                .unwrap_or_default()
        });
        let empty = listed.items.is_empty();
        let groups = ["expected", "edited", "changed", "later"]
            .into_iter()
            .filter_map(|origin| {
                let rows = listed
                    .items
                    .iter()
                    .filter(|item| item.origin == origin)
                    .cloned()
                    .collect::<Vec<_>>();
                (!rows.is_empty()).then(|| {
                    view! {
                        <h4>{t(loc, origin_key(origin))}</h4>
                        {rows.into_iter().map(|item| {
                            let note = notes.get(&item.path).cloned();
                            let checked_path = item.path.clone();
                            let toggle_path = item.path.clone();
                            let state_path = item.path.clone();
                            let state = create_memo(move |_| {
                                sync_states.with(|states| states.get(&state_path).cloned().unwrap_or_default())
                            });
                            let exists = item.exists;
                            let local_path = item.local_path.clone();
                            view! {
                                <label class="session-result-file" class:missing=!exists data-state=state>
                                    <input type="checkbox"
                                        disabled=move || !selectable(exists, &state.get()) || sync_progress.get().is_some()
                                        prop:checked=move || selected.with(|paths| paths.contains(&checked_path))
                                        on:change=move |ev| {
                                            let checked = event_target_checked(&ev);
                                            selected.update(|paths| {
                                                if checked {
                                                    paths.insert(toggle_path.clone());
                                                } else {
                                                    paths.remove(&toggle_path);
                                                }
                                            });
                                        } />
                                    <span class="session-result-file-main">
                                        <span class="session-result-file-name" title=item.path.clone()>{item.display_path.clone()}</span>
                                        {note.filter(|note| !note.is_empty()).map(|note| view! {
                                            <span class="session-result-file-note">{note}</span>
                                        })}
                                    </span>
                                    {move || {
                                        let state = state.get();
                                        let key = match state.as_str() {
                                            _ if !exists => "result.state_missing",
                                            "synced" => "result.state_synced",
                                            "outdated" => "result.state_outdated",
                                            "linked" => "result.state_linked",
                                            _ => return None,
                                        };
                                        let title = matches!(state.as_str(), "synced" | "outdated")
                                            .then(|| local_path.clone());
                                        Some(view! {
                                            <span class="session-result-file-state" title=title>{t(loc, key)}</span>
                                        })
                                    }}
                                    <span class="session-result-file-size" class:large=item.large>
                                        {item.size_bytes.map(|size| format_bytes(size.max(0) as u64))}
                                    </span>
                                </label>
                            }
                        }).collect_view()}
                    }
                })
            })
            .collect_view();
        view! {
            {empty.then(|| view! { <div class="side-hint">{t(loc, "result.files_empty")}</div> })}
            {groups}
            {listed.truncated.then(|| view! {
                <p class="session-result-note">{t(loc, "result.files_truncated")}</p>
            })}
            {listed.scan_note.as_deref().and_then(scan_note_key).map(|key| view! {
                <p class="session-result-note">{t(loc, key)}</p>
            })}
        }
        .into_view()
    };

    move || {
        let session_id = open.get()?;
        let jump_id = session_id.clone();
        let elsewhere = active_session.get_untracked().as_deref() != Some(session_id.as_str());
        let busy = move || sync_progress.get().is_some();
        let picked = move || {
            selected.with(|selected| {
                outputs.with(|outputs| {
                    outputs
                        .iter()
                        .flat_map(|outputs| &outputs.items)
                        .filter(|item| selected.contains(&item.path))
                        .fold((0_usize, 0_u64), |(count, bytes), item| {
                            (
                                count + 1,
                                bytes + item.size_bytes.unwrap_or_default().max(0) as u64,
                            )
                        })
                })
            })
        };
        Some(view! {
            <div class="overlay session-result-overlay" role="presentation" on:click=move |_| open.set(None)>
                <div class="modal session-result-modal" data-testid="session-result-modal"
                    role="dialog" aria-modal="true"
                    aria-label=move || t(locale.get(), "result.title")
                    on:click=|ev| ev.stop_propagation()>
                    <div class="ps-head">
                        <h2>{move || t(locale.get(), "result.title")}</h2>
                        <button type="button" class="ps-close"
                            title=move || t(locale.get(), "codex.close")
                            aria-label=move || t(locale.get(), "codex.close")
                            on:click=move |_| open.set(None)>{compose_icon("close")}</button>
                    </div>
                    {move || header_error.get().map(|error| view! {
                        <p class="session-result-error" role="alert">{error}</p>
                    })}
                    {move || result.get().map(|result| {
                        let loc = locale.get();
                        let ended = result.ended_at_ms.map(|at| format_message_datetime(at / 1000, loc));
                        view! {
                            <div class="session-result-source">
                                {compose_icon(if result.context_id == "local" { "computer" } else { "server" })}
                                <strong>{source_label(&result, loc)}</strong>
                                {result.cwd.clone().map(|cwd| view! { <code title=cwd.clone()>{cwd.clone()}</code> })}
                                {ended.map(|ended| view! { <span>{ended}</span> })}
                            </div>
                            {result.handoff.clone().map(|handoff| view! {
                                <p class="session-result-note" title=handoff.folder.clone()>
                                    {tf(loc, "result.from_handoff", &[("title", &handoff.title)])}
                                </p>
                            })}
                            {(!result.context_available).then(|| view! {
                                <p class="session-result-note warn">{t(loc, "result.source_gone")}</p>
                            })}
                        }
                    })}
                    <div class="session-result-body">
                        {move || result.with(Option::is_some).then(|| view! {
                            {summary_view}
                            <section class="session-result-files" data-testid="session-result-files">
                                <div class="session-result-files-head">
                                    <h3>{move || t(locale.get(), "result.files")}</h3>
                                    <button type="button" class="icon-btn"
                                        title=move || t(locale.get(), "codex.refresh")
                                        aria-label=move || t(locale.get(), "codex.refresh")
                                        disabled=move || files_loading.get() || busy()
                                        on:click=move |_| if let Some(id) = open.get_untracked() { load_files(id) }>
                                        {compose_icon("refresh")}
                                    </button>
                                </div>
                                {files_view}
                                {move || {
                                    let failures = sync_failures.get();
                                    (!failures.is_empty()).then(|| view! {
                                        <ul class="session-result-error" role="alert">
                                            {failures.into_iter().map(|failure| view! {
                                                <li><code>{failure.path}</code>" "{failure.error}</li>
                                            }).collect_view()}
                                        </ul>
                                    })
                                }}
                            </section>
                        })}
                    </div>
                    <div class="session-result-foot">
                        <span class="session-result-picked" role="status" aria-live="polite">
                            {move || {
                                let loc = locale.get();
                                if let Some((done, total)) = sync_progress.get() {
                                    return tf(loc, "result.syncing", &[
                                        ("done", &done.to_string()),
                                        ("total", &total.to_string()),
                                    ]);
                                }
                                match picked() {
                                    (0, _) => result.with(|result| result.as_ref().map(|result| {
                                        tf(loc, "result.sync_to", &[("dir", &result.sync_dir)])
                                    })).unwrap_or_default(),
                                    (count, bytes) => tf(loc, "result.picked", &[
                                        ("n", &count.to_string()),
                                        ("size", &format_bytes(bytes)),
                                    ]),
                                }
                            }}
                        </span>
                        {elsewhere.then(|| view! {
                            <button type="button" class="btn-ghost"
                                on:click=move |_| open_session.call(jump_id.clone())>
                                {compose_icon("chat")}
                                <span>{move || t(locale.get(), "result.open_session")}</span>
                            </button>
                        })}
                        {move || outputs.with(|o| o.as_ref().is_some_and(|o| o.can_link)).then(|| view! {
                            <button type="button" class="btn-ghost"
                                title=move || t(locale.get(), "result.link_hint")
                                disabled=move || busy() || picked().0 == 0
                                on:click=move |_| sync(true)>
                                {compose_icon("link")}
                                <span>{move || t(locale.get(), "result.link")}</span>
                            </button>
                        })}
                        <button type="button" class="btn-primary"
                            disabled=move || busy() || picked().0 == 0
                            on:click=move |_| sync(false)>
                            {move || t(locale.get(), "result.sync")}
                        </button>
                    </div>
                </div>
            </div>
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, origin: &str, state: &str, large: bool) -> ExternalSessionOutput {
        ExternalSessionOutput {
            path: path.into(),
            display_path: path.into(),
            origin: origin.into(),
            exists: true,
            size_bytes: Some(1),
            modified_at_ms: Some(1),
            local_path: path.into(),
            sync_state: state.into(),
            large,
        }
    }

    #[test]
    fn only_deliverables_and_recommended_files_are_preselected() {
        let mut missing = item("/missing", "expected", "none", false);
        missing.exists = false;
        let items = [
            item("/deliverable", "expected", "none", false),
            item("/updated", "expected", "outdated", false),
            item("/have", "expected", "synced", false),
            item("/linked", "expected", "linked", false),
            item("/huge", "expected", "none", true),
            missing,
            item("/kept", "changed", "none", false),
            item("/log", "changed", "none", false),
            item("/script", "edited", "none", false),
        ];
        let summary = ExternalResultSummary {
            files: [("/kept", true), ("/log", false)]
                .map(|(path, keep)| ExternalResultFileNote {
                    path: path.into(),
                    note: String::new(),
                    keep,
                })
                .into(),
            ..Default::default()
        };
        let of = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect::<HashSet<_>>();
        assert_eq!(suggested(&items, None), of(&["/deliverable", "/updated"]));
        assert_eq!(
            suggested(&items, Some(&summary)),
            of(&["/deliverable", "/updated", "/kept"])
        );
    }
}
