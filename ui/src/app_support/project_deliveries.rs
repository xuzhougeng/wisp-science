//! Review local deliverables in place above the chat. A scan never imports.
use super::*;

#[component]
pub(crate) fn ProjectDeliveries(
    locale: RwSignal<Locale>,
    project_id: Signal<Option<String>>,
    on_imported: Callback<String>,
    open_result: RwSignal<Option<String>>,
    open_session: Callback<String>,
) -> impl IntoView {
    let project = create_memo(move |_| project_id.get());
    let rows = create_rw_signal(Vec::<ProjectDelivery>::new());
    let dismissed = create_rw_signal(HashSet::<String>::new());
    let chosen = create_rw_signal(String::new());
    let selected = create_rw_signal(HashSet::<String>::new());
    // A running turn can temporarily remove the whole row. Retain opt-outs
    // across that gap, but require fresh consent for large files.
    let excluded = store_value(HashMap::<String, HashSet<String>>::new());
    let expanded = create_rw_signal(true);
    let busy = create_rw_signal(false);
    let scanning = create_rw_signal(false);
    let epoch = create_rw_signal(0_u64);
    let error = create_rw_signal(None::<String>);
    let receipt = create_rw_signal(None::<ProjectDeliveryImport>);
    let pending = create_memo(move |_| {
        rows.get()
            .into_iter()
            .filter(|row| !dismissed.with(|ids| ids.contains(&row.source_path)))
            .collect::<Vec<_>>()
    });
    let current = create_memo(move |_| {
        let path = chosen.get();
        pending.with(|rows| {
            rows.iter()
                .find(|row| row.source_path == path)
                .or_else(|| rows.first())
                .cloned()
        })
    });
    create_effect(move |_| {
        selected.set(current.with(|row| {
            let Some(row) = row else {
                return HashSet::new();
            };
            excluded.with_value(|by_source| {
                let skip = by_source.get(&row.source_path);
                row.files
                    .iter()
                    .filter(|file| !file.large && !skip.is_some_and(|s| s.contains(&file.path)))
                    .map(|file| file.path.clone())
                    .collect()
            })
        }));
        expanded.set(true);
    });

    let scan = move || {
        let Some(id) = project.get_untracked() else {
            return;
        };
        if scanning.get_untracked() || busy.get_untracked() {
            return;
        }
        let at = epoch.get_untracked();
        scanning.set(true);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({"projectId": id})).unwrap();
            let result = invoke_checked("discover_project_deliveries", args).await;
            if epoch.try_get_untracked() != Some(at) {
                return;
            }
            scanning.set(false);
            if let Ok(Ok(found)) =
                result.map(serde_wasm_bindgen::from_value::<Vec<ProjectDelivery>>)
            {
                rows.set(found);
            }
        });
    };
    create_effect(move |_| {
        project.track();
        epoch.update(|n| *n += 1);
        scanning.set(false);
        busy.set(false);
        dismissed.set(HashSet::new());
        excluded.set_value(HashMap::new());
        chosen.set(String::new());
        rows.set(vec![]);
        error.set(None);
        receipt.set(None);
        scan();
    });
    let focus = window_event_listener(ev::focus, move |_| scan());
    on_cleanup(move || focus.remove());
    // A second window can finish a turn while Wisp stays in the foreground.
    if let Ok(handle) = set_interval_with_handle(
        move || {
            if !document().hidden() {
                scan()
            }
        },
        std::time::Duration::from_secs(60),
    ) {
        on_cleanup(move || handle.clear());
    }

    let import = move || {
        let Some(row) = current.get_untracked() else {
            return;
        };
        let Some(id) = project.get_untracked() else {
            return;
        };
        if busy.get_untracked() || selected.with_untracked(HashSet::is_empty) {
            return;
        }
        let paths = row
            .files
            .iter()
            .filter(|file| selected.with_untracked(|s| s.contains(&file.path)))
            .map(|file| file.path.clone())
            .collect::<Vec<_>>();
        // Invalidate a scan that may still be returning the old revision.
        epoch.update(|n| *n += 1);
        let at = epoch.get_untracked();
        scanning.set(false);
        busy.set(true);
        error.set(None);
        receipt.set(None);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({
                "projectId": id, "sourcePath": row.source_path,
                "revision": row.revision, "paths": paths,
            }))
            .unwrap();
            let reply = invoke_checked("import_project_delivery", args).await;
            if epoch.try_get_untracked() != Some(at) {
                return;
            }
            busy.set(false);
            match reply.map(serde_wasm_bindgen::from_value::<ProjectDeliveryImport>) {
                Ok(Ok(done)) => {
                    excluded.update_value(|by_source| {
                        by_source.remove(&row.source_path);
                    });
                    rows.update(|items| items.retain(|item| item.source_path != row.source_path));
                    on_imported.call(done.session_id.clone());
                    receipt.set(Some(done));
                }
                Err(e) => {
                    let reason = js_error_text(e);
                    error.set(Some(localize_backend(locale.get_untracked(), &reason)));
                    if reason == "project_delivery_changed" {
                        rows.set(vec![]);
                        scan();
                    }
                }
                _ => error.set(Some(t(locale.get_untracked(), "delivery.failed"))),
            }
        });
    };

    view! {
        {move || receipt.get().map(|done| {
            let loc = locale.get();
            let id = done.session_id;
            let result_id = id.clone();
            view! {
                <section class="project-delivery delivery-receipt" role="status" data-testid="delivery-receipt">
                    <div class="delivery-head">
                        <strong>{tf(loc, "delivery.done", &[("n", &done.outputs.synced.len().to_string())])}</strong>
                        <button type="button" class="btn-ghost" on:click=move |_| {
                            receipt.set(None);
                            open_session.call(id.clone());
                        }>{t(loc, "result.open_session")}</button>
                        <button type="button" class="btn-ghost" on:click=move |_| open_result.set(Some(result_id.clone()))>
                            {t(loc, "result.open")}
                        </button>
                        <button type="button" class="icon-btn" aria-label=t(loc, "codex.close")
                            on:click=move |_| receipt.set(None)>{compose_icon("close")}</button>
                    </div>
                    {(!done.outputs.failed.is_empty()).then(|| view! {
                        <div class="delivery-errors" role="alert">
                            {t(loc, "delivery.partial")}
                            {done.outputs.failed.into_iter().map(|file| view! {
                                <div>{file.path}" · "{file.error}</div>
                            }).collect_view()}
                        </div>
                    })}
                </section>
            }
        })}
        {move || error.get().map(|message| view! {
            <div class="project-delivery delivery-head delivery-errors" role="alert">
                <span>{message}</span>
                <button type="button" class="icon-btn" aria-label=t(locale.get(), "codex.close")
                    on:click=move |_| error.set(None)>{compose_icon("close")}</button>
            </div>
        })}
        {move || current.get().map(|row| {
            let loc = locale.get();
            let source = row.source_path.clone();
            let total = row.files.len().to_string();
            let has_large = row.files.iter().any(|file| file.large);
            let action = if row.update { "delivery.update" } else { "delivery.import" };
            view! {
                <section class="project-delivery" data-testid="project-delivery">
                    <div class="delivery-head">
                        <button type="button" class="delivery-toggle" aria-expanded=move || expanded.get().to_string()
                            on:click=move |_| expanded.update(|open| *open = !*open)>
                            {move || compose_icon(if expanded.get() { "chevron-up" } else { "chevron-down" })}
                            <span>{t(loc, "delivery.source")}</span>
                            <span>{move || tf(loc, "delivery.picked", &[
                                ("n", &selected.with(HashSet::len).to_string()), ("total", &total),
                            ])}</span>
                        </button>
                        {move || {
                            let options = pending.get();
                            if options.len() > 1 {
                                view! {
                                    <select aria-label=t(loc, "delivery.choose") disabled=move || busy.get()
                                        on:change=move |ev| { chosen.set(event_target_value(&ev)); error.set(None); }>
                                        {options.into_iter().map(|item| {
                                            let active = item.revision == row.revision;
                                            view! { <option value=item.source_path selected=active>{item.title}</option> }
                                        }).collect_view()}
                                    </select>
                                }.into_view()
                            } else {
                                view! { <strong title=row.title.clone()>{row.title.clone()}</strong> }.into_view()
                            }
                        }}
                        <button type="button" class="delivery-import"
                            disabled=move || busy.get() || selected.with(HashSet::is_empty)
                            on:click=move |_| import()>
                            {move || t(locale.get(), if busy.get() { "delivery.busy" } else { action })}
                        </button>
                        <button type="button" class="icon-btn" disabled=move || busy.get()
                            title=t(loc, "delivery.later") aria-label=t(loc, "delivery.later")
                            on:click=move |_| {
                                dismissed.update(|ids| { ids.insert(source.clone()); });
                                error.set(None);
                            }>{compose_icon("close")}</button>
                    </div>
                    <div class="delivery-review" hidden=move || !expanded.get()>
                        <div class="delivery-files">
                            {row.files.into_iter().map(|file| {
                                let path = file.path.clone();
                                let toggle_path = file.path.clone();
                                let source = row.source_path.clone();
                                view! {
                                    <label>
                                        <input type="checkbox" disabled=move || busy.get()
                                            prop:checked=move || selected.with(|s| s.contains(&path))
                                            on:change=move |ev| {
                                                let checked = event_target_checked(&ev);
                                                excluded.update_value(|by_source| {
                                                    let skip = by_source.entry(source.clone()).or_default();
                                                    if checked { skip.remove(&toggle_path); }
                                                    else { skip.insert(toggle_path.clone()); }
                                                });
                                                selected.update(|s| {
                                                    if checked { s.insert(toggle_path.clone()); }
                                                    else { s.remove(&toggle_path); }
                                                });
                                            } />
                                        <span title=file.path.clone()>{file.path.clone()}</span>
                                        <small class:large=file.large>{format_bytes(file.size_bytes)}</small>
                                    </label>
                                }
                            }).collect_view()}
                        </div>
                        <div class="delivery-hint">
                            {t(loc, "delivery.hint")}
                            {has_large.then(|| t(loc, "delivery.large"))}
                            {row.truncated.then(|| t(loc, "result.files_truncated"))}
                        </div>
                    </div>
                </section>
            }
        })}
    }
}
