use crate::agent_workflows::{workflow_studio as workflow_studio_view, AgentPanelState};
use crate::app_support::{
    allow_drop, apply_base_url_suggestions, blank_conn_secret_field, build_conn_json,
    close_details_ancestor, compose_icon, conn_form_from_row, context_capability_summary,
    drag_session_id, endpoint_has_stored_key, focus_element_soon, format_relative_time,
    import_custom_css_from_input, join_tags, js_error_text, model_form_entry, model_form_proxy,
    new_acp_form, new_conn_form, new_model_form, profile_to_form, provider_entries_are_pristine,
    quick_action_label, reviewer_backend_key, reviewer_backend_label,
    reviewer_missing_acp_profile_id, set_reviewer_backend, settings_nav_entry_matches,
    settings_section_label, settings_subpage_label, show_toast, skill_matches_filter,
    start_session_drag, DefaultAnalysisSelect, SpecialistTransfer, CRED_GROUPS,
    SETTINGS_NAV_GROUPS,
};
use crate::bindings::{invoke, invoke_checked, is_mac, is_windows, open_external_url};
use crate::dto::*;
use crate::i18n::{localize_backend, set_document_lang, t, tf, use_locale, Locale};
use crate::network_settings::{route_error, ProxyRouteField, SubscriptionRouteField};
use crate::text::{
    dom_value, endpoint_host, event_target_checked, event_target_input, event_target_value,
    format_bytes, join_api_url,
};
use crate::window_capture_escape;
use leptos::*;
use serde_wasm_bindgen::to_value;
use std::collections::{BTreeSet, HashMap, HashSet};
use wasm_bindgen::JsValue;

/// Disconnects Magpie; the personal model profiles apply again after a restart.
const MAGPIE_DISCONNECT_COMMAND: &str = "magpie wisp-science default";

/// Editing a field clears its Save / Test connection error mark.
fn clear_invalid(form: &mut ModelForm, field: &str) {
    form.invalid_fields.retain(|known| known != field);
}

/// A fetched model list belongs to the Base URL it came from.
fn clear_endpoint_models(form: &mut ModelForm) {
    form.endpoint_models.clear();
    form.endpoint_models_status = None;
}

fn session_identity_enabled(form: &ModelForm) -> bool {
    form.send_session_id.unwrap_or_else(|| {
        web_sys::Url::new(&join_api_url(&form.api_url, &form.endpoint_suffix))
            .ok()
            .is_some_and(|url| {
                matches!(url.protocol().as_str(), "http:" | "https:")
                    && url.hostname() == "opencode.ai"
                    && (url.pathname() == "/zen" || url.pathname().starts_with("/zen/"))
            })
    })
}

#[component]
fn SettingsNavigation(
    locale: RwSignal<Locale>,
    settings_section: RwSignal<String>,
    go_settings_section: Callback<String>,
    show_settings: RwSignal<bool>,
) -> impl IntoView {
    let search = create_rw_signal(String::new());
    view! {
        <nav class="settings-nav" aria-label=move || t(locale.get(), "settings.title")>
            <button type="button" class="settings-app-back settings-head-close"
                on:click=move |_| show_settings.set(false)>
                {compose_icon("chevron-left")}
                <span>{move || t(locale.get(), "settings.back_to_app")}</span>
            </button>
            <div class="settings-nav-title">{move || t(locale.get(), "settings.title")}</div>
            <input type="search" class="settings-nav-search"
                aria-label=move || t(locale.get(), "settings.search")
                placeholder=move || t(locale.get(), "settings.search")
                prop:value=move || search.get()
                on:input=move |ev| search.set(event_target_value(&ev)) />
            {move || {
                let query = search.get().trim().to_lowercase();
                let loc = locale.get();
                let mut count = 0;
                let groups = SETTINGS_NAV_GROUPS.iter().filter_map(|(group, entries)| {
                    let entries = entries.iter().filter(|(section, aliases)| {
                        settings_nav_entry_matches(&query, group, section, aliases, loc)
                    }).collect::<Vec<_>>();
                    count += entries.len();
                    (!entries.is_empty()).then(|| view! {
                        <div class="settings-nav-group" role="group" aria-label=t(loc, group)>
                            <span class="settings-nav-label">{t(loc, group)}</span>
                            {entries.into_iter().map(|&(section, _)| view! {
                                <button type="button"
                                    data-testid=format!("settings-nav-{section}")
                                    class:active=move || settings_section.get() == section
                                    aria-current=move || (settings_section.get() == section).then_some("page")
                                    on:click=move |_| go_settings_section.call(section.into())>
                                    {settings_section_label(loc, section)}
                                </button>
                            }).collect_view()}
                        </div>
                    })
                }).collect_view();
                view! {
                    {groups}
                    {(count == 0).then(|| view! {
                        <p class="settings-nav-empty" role="status">{t(loc, "settings.search_empty")}</p>
                    })}
                }
            }}
        </nav>
    }
}

/// The edited API endpoint's own network route.
fn model_proxy_route(
    model_form: RwSignal<Option<ModelForm>>,
    models: RwSignal<Vec<ModelProfile>>,
) -> impl IntoView {
    view! {
        <ProxyRouteField
            value=Signal::derive(move || model_form.with(|form| form.as_ref().map(|form| model_form_proxy(&models.get(), form)).unwrap_or_default()))
            custom=Signal::derive(move || model_form.with(|form| form.as_ref().is_some_and(|form| form.proxy_custom)))
            on_change=Callback::new(move |(value, custom): (String, bool)| model_form.update(|form| if let Some(form) = form {
                form.proxy_url = Some(value);
                form.proxy_custom = custom;
            }))
            category="network.model"
            hint="models.proxy_hint"
            test_id="model-proxy" />
    }
}

fn model_advanced_options(
    locale: RwSignal<Locale>,
    model_form: RwSignal<Option<ModelForm>>,
) -> impl IntoView {
    view! {
        <details class="model-advanced-options" data-testid="model-advanced-options">
            <summary>{move || t(locale.get(), "models.advanced_options")}</summary>
            <p class="hint model-request-intro">{move || t(locale.get(), "models.request_headers_hint")}</p>
            <div class="model-request-headers">
                <div class="model-request-header">
                <label class="settings-check">
                    <input type="checkbox" data-testid="model-send-user-agent"
                        aria-describedby="model-user-agent-purpose"
                        prop:checked=move || model_form.get().is_some_and(|form| form.send_user_agent)
                        on:change=move |ev| model_form.update(|form| if let Some(form) = form {
                            form.send_user_agent = event_target_checked(&ev);
                        }) />
                    <span>{move || t(locale.get(), "models.send_user_agent")}</span>
                </label>
                <p class="hint" id="model-user-agent-purpose">{move || t(locale.get(), "models.user_agent_purpose")}</p>
                <label>{move || t(locale.get(), "models.user_agent_value")}
                    <input data-testid="model-user-agent"
                        disabled=move || !model_form.get().is_some_and(|form| form.send_user_agent)
                        aria-describedby="model-user-agent-hint"
                        placeholder="wisp-science"
                        prop:value=move || model_form.get().map(|f| f.user_agent).unwrap_or_default()
                        on:input=move |ev| model_form.update(|form| if let Some(form) = form {
                            form.user_agent = event_target_input(&ev).value();
                        }) />
                </label>
                <span id="model-user-agent-hint" class="hint">
                    {move || t(locale.get(), "models.user_agent_hint")}
                </span>
                <div class="model-request-preview">
                    <span>{move || t(locale.get(), "models.request_header_preview")}</span>
                    <code data-testid="model-user-agent-preview">{move || {
                        let form = model_form.get();
                        if let Some(form) = form.filter(|form| form.send_user_agent) {
                            let value = form.user_agent.trim();
                            format!("User-Agent: {}", if value.is_empty() { "wisp-science" } else { value })
                        } else {
                            t(locale.get(), "models.request_header_disabled").to_string()
                        }
                    }}</code>
                </div>
                </div>
                <div class="model-request-header">
                <label class="settings-check">
                    <input type="checkbox" data-testid="model-send-session-id"
                        aria-describedby="model-session-purpose"
                        prop:checked=move || model_form.get().is_some_and(|form| session_identity_enabled(&form))
                        on:change=move |ev| model_form.update(|form| if let Some(form) = form {
                            form.send_session_id = Some(event_target_checked(&ev));
                        }) />
                    <span>{move || t(locale.get(), "models.send_session_id")}</span>
                </label>
                <p class="hint" id="model-session-purpose">{move || t(locale.get(), "models.session_identity_purpose")}</p>
                <label>{move || t(locale.get(), "models.session_header_name")}
                    <input data-testid="model-session-header-name" placeholder="x-opencode-session"
                        aria-describedby="model-session-header-hint"
                        disabled=move || !model_form.get().is_some_and(|form| session_identity_enabled(&form))
                        prop:value=move || model_form.get().map(|form| form.session_header_name).unwrap_or_default()
                        on:input=move |ev| model_form.update(|form| if let Some(form) = form {
                            form.session_header_name = event_target_input(&ev).value();
                        }) />
                </label>
                <span class="hint" id="model-session-header-hint">{move || t(locale.get(), "models.session_identity_hint")}</span>
                <div class="model-request-preview">
                    <span>{move || t(locale.get(), "models.request_header_preview")}</span>
                    <code data-testid="model-session-header-preview">{move || {
                        let form = model_form.get();
                        if let Some(form) = form.filter(session_identity_enabled) {
                            let name = form.session_header_name.trim();
                            format!("{}: {}", if name.is_empty() { "x-opencode-session" } else { name },
                                t(locale.get(), "models.session_id_generated"))
                        } else {
                            t(locale.get(), "models.request_header_disabled").to_string()
                        }
                    }}</code>
                </div>
                </div>
            </div>
        </details>
    }
}

fn connector_parameter_type(schema: &serde_json::Value) -> String {
    match schema.get("type") {
        Some(serde_json::Value::String(kind)) => kind.clone(),
        Some(serde_json::Value::Array(kinds)) => kinds
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" | "),
        _ => String::new(),
    }
}

#[component]
fn ConnectorToolDocumentation(locale: RwSignal<Locale>, tool: ConnectorTool) -> impl IntoView {
    let description = if tool.description.trim().is_empty() {
        t(locale.get(), "conn.description_missing").to_string()
    } else {
        tool.description
    };
    view! {
        <div class="conn-tool-documentation" data-testid="connector-tool-documentation">
            <p class="conn-tool-description">{description}</p>
            {tool.input_schema.map(|schema| {
                let properties = schema.get("properties").and_then(|v| v.as_object()).cloned().unwrap_or_default();
                let required = schema.get("required").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let examples = schema.get("examples").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                view! {
                    <h4>{move || t(locale.get(), "conn.parameters")}</h4>
                    {if properties.is_empty() {
                        view! { <p class="hint">{move || t(locale.get(), "conn.no_named_parameters")}</p> }.into_view()
                    } else {
                        view! {
                            <div class="conn-parameters-scroll">
                                <table class="conn-parameters">
                                    <thead><tr>
                                        <th>{move || t(locale.get(), "conn.parameter")}</th>
                                        <th>{move || t(locale.get(), "conn.parameter_type")}</th>
                                        <th>{move || t(locale.get(), "conn.parameter_description")}</th>
                                    </tr></thead>
                                    <tbody>{properties.into_iter().map(|(name, property)| {
                                        let is_required = required.iter().any(|value| value.as_str() == Some(&name));
                                        let kind = connector_parameter_type(&property);
                                        let description = property.get("description").and_then(|v| v.as_str()).unwrap_or_default().to_string();
                                        let default = property.get("default").map(|value| value.to_string());
                                        view! { <tr>
                                            <td><code>{name}</code>{is_required.then(|| view! { <span class="conn-required">{move || t(locale.get(), "conn.required")}</span> })}</td>
                                            <td><code>{kind}</code></td>
                                            <td>{description}{default.map(|value| view! { <div class="hint">{move || t(locale.get(), "conn.default_value")} ": " <code>{value}</code></div> })}</td>
                                        </tr> }
                                    }).collect_view()}</tbody>
                                </table>
                            </div>
                        }.into_view()
                    }}
                    <details class="conn-schema"><summary>{move || t(locale.get(), "conn.input_schema")}</summary>
                        <pre>{serde_json::to_string_pretty(&schema).unwrap_or_default()}</pre>
                    </details>
                    {(!examples.is_empty()).then(|| view! {
                        <h4>{move || t(locale.get(), "conn.examples")}</h4>
                        <pre>{serde_json::to_string_pretty(&examples).unwrap_or_default()}</pre>
                    })}
                }
            })}
            {tool.output_schema.map(|schema| view! {
                <details class="conn-schema"><summary>{move || t(locale.get(), "conn.output_schema")}</summary>
                    <pre>{serde_json::to_string_pretty(&schema).unwrap_or_default()}</pre>
                </details>
            })}
        </div>
    }
}

/// Pending "确定删除?" confirmation. Both models and ACP agents route through
/// one overlay so the confirm gate lives in a single place. The signal is owned
/// by the app so the window-level Escape stack can close it before settings.
#[derive(Clone)]
pub(super) enum DeleteConfirm {
    Model {
        id: String,
        label: String,
    },
    Acp {
        id: String,
        label: String,
    },
    Plugin {
        id: String,
        version: String,
        label: String,
    },
    Skill {
        name: String,
        label: String,
    },
    /// Deleting a project copy that another copy keeps available.
    ProjectSkillCopy {
        name: String,
        label: String,
    },
    /// Dropping a server: `detail` reports what would be abandoned there.
    Host {
        alias: String,
        label: String,
        detail: String,
    },
    CodexAccount {
        id: String,
        label: String,
    },
}

impl DeleteConfirm {
    fn label(&self) -> &str {
        match self {
            DeleteConfirm::Model { label, .. }
            | DeleteConfirm::Acp { label, .. }
            | DeleteConfirm::Plugin { label, .. }
            | DeleteConfirm::Skill { label, .. }
            | DeleteConfirm::ProjectSkillCopy { label, .. }
            | DeleteConfirm::Host { label, .. }
            | DeleteConfirm::CodexAccount { label, .. } => label,
        }
    }
}

/// Localized name for a catalog sound. macOS sound names are proper nouns and
/// have no translation keys, so they keep the backend label.
fn notification_sound_label(locale: Locale, sound: &NotificationSound) -> String {
    let key = format!("notify_sound.{}", sound.id);
    let text = t(locale, &key);
    if text == key {
        sound.label.clone()
    } else {
        text
    }
}

/// The choices of **Browser to open**: value, label, and whether it is the
/// chosen one. A program chosen by its path is listed under that path.
fn browser_launch_options(
    locale: Locale,
    current: &BrowserLaunchSettings,
) -> Vec<(String, String, bool)> {
    let system = match &current.system_default {
        Some(name) => tf(
            locale,
            "browser.launch_target_system_named",
            &[("name", name)],
        ),
        None => t(locale, "browser.launch_target_system").into(),
    };
    let mut options = vec![("system".to_string(), system)];
    options.extend(
        current
            .browsers
            .iter()
            .map(|browser| (browser.id.clone(), browser.label.clone())),
    );
    let target = match current.target.as_str() {
        "" => "system",
        target => target,
    };
    if !options.iter().any(|(value, _)| value == target) {
        options.push((target.to_string(), target.to_string()));
    }
    options
        .into_iter()
        .map(|(value, label)| {
            let selected = value == target;
            (value, label, selected)
        })
        .collect()
}

fn trust_alias(context_id: &str) -> &str {
    context_id.strip_prefix("ssh:").unwrap_or(context_id)
}

/// i18n label for a `get_storage_usage` entry key.
fn storage_entry_label_key(key: &str) -> &'static str {
    match key {
        "database" => "settings.storage.database",
        "python" => "settings.storage.python",
        "plugins" => "settings.storage.plugins",
        "workspace" => "settings.storage.workspace",
        _ => "settings.storage.other",
    }
}

const USAGE_SESSION_PAGE_SIZE: usize = 20;
const USAGE_MODEL_COLORS: [&str; 8] = [
    "#7c3aed", "#0ea5e9", "#10b981", "#f59e0b", "#ef4444", "#ec4899", "#6366f1", "#64748b",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsageActivityMode {
    Daily,
    Weekly,
    Cumulative,
}

#[derive(Clone, Debug, PartialEq)]
struct UsageActivityCell {
    period: String,
    tokens: i64,
    level: u8,
    future: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct UsageModelSlice {
    label: String,
    tokens: i64,
    color: &'static str,
}

fn usage_level(value: i64, max: i64) -> u8 {
    if value <= 0 || max <= 0 {
        0
    } else {
        (((value as f64 / max as f64) * 4.0).ceil() as u8).clamp(1, 4)
    }
}

fn usage_activity_cells(days: &[TokenUsageDay], mode: UsageActivityMode) -> Vec<UsageActivityCell> {
    if mode == UsageActivityMode::Daily {
        let max = days
            .iter()
            .filter(|day| !day.future)
            .map(|day| day.tokens)
            .max()
            .unwrap_or(0);
        return days
            .iter()
            .map(|day| UsageActivityCell {
                period: day.date.clone(),
                tokens: day.tokens,
                level: if day.future {
                    0
                } else {
                    usage_level(day.tokens, max)
                },
                future: day.future,
            })
            .collect();
    }

    let weekly = days
        .chunks(7)
        .map(|week| {
            week.iter()
                .filter(|day| !day.future)
                .map(|day| day.tokens.max(0))
                .sum::<i64>()
        })
        .collect::<Vec<_>>();
    let amounts = if mode == UsageActivityMode::Cumulative {
        let mut running = 0i64;
        weekly
            .iter()
            .map(|tokens| {
                running = running.saturating_add(*tokens);
                running
            })
            .collect::<Vec<_>>()
    } else {
        weekly
    };
    let max = amounts.iter().copied().max().unwrap_or(0);
    days.chunks(7)
        .zip(amounts)
        .flat_map(|(week, tokens)| {
            let fill = if tokens <= 0 || max <= 0 {
                0
            } else {
                ((tokens as f64 / max as f64 * week.len() as f64).ceil() as usize)
                    .clamp(1, week.len())
            };
            let start = week.first().map(|day| day.date.as_str()).unwrap_or("");
            let end = week
                .iter()
                .rev()
                .find(|day| !day.future)
                .or_else(|| week.last())
                .map(|day| day.date.as_str())
                .unwrap_or("");
            let period = if mode == UsageActivityMode::Cumulative {
                end.to_string()
            } else {
                format!("{start} – {end}")
            };
            (0..week.len())
                .map(move |row| UsageActivityCell {
                    period: period.clone(),
                    tokens,
                    level: if row + fill >= week.len() {
                        usage_level(tokens, max).max(1)
                    } else {
                        0
                    },
                    future: false,
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn usage_activity_months(days: &[TokenUsageDay]) -> Vec<(usize, u32)> {
    let mut previous = None;
    days.chunks(7)
        .enumerate()
        .filter_map(|(week, days)| {
            let month = days.first()?.date.get(5..7)?.parse::<u32>().ok()?;
            if previous == Some(month) {
                None
            } else {
                previous = Some(month);
                Some((week, month))
            }
        })
        .collect()
}

fn usage_month_label(month: u32, locale: Locale) -> String {
    const EN: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if locale == Locale::Zh {
        format!("{month}月")
    } else {
        EN.get(month.saturating_sub(1) as usize)
            .copied()
            .unwrap_or("")
            .to_string()
    }
}

fn usage_model_slices(
    rows: &[ModelTokenUsage],
    profiles: &[ModelProfile],
    unknown: &str,
    other: &str,
) -> Vec<UsageModelSlice> {
    let mut merged = HashMap::<String, i64>::new();
    for row in rows.iter().filter(|row| row.tokens > 0) {
        let label = profiles
            .iter()
            .find(|profile| profile.id == row.model)
            .map(|profile| {
                if profile.model.trim().is_empty() {
                    profile.label.as_str()
                } else {
                    profile.model.as_str()
                }
            })
            .unwrap_or_else(|| {
                if row.model == "unknown" {
                    unknown
                } else {
                    row.model.as_str()
                }
            })
            .to_string();
        *merged.entry(label).or_insert(0) += row.tokens;
    }
    let mut totals = merged.into_iter().collect::<Vec<_>>();
    totals.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    if totals.len() > 8 {
        let remainder = totals.drain(7..).map(|(_, tokens)| tokens).sum();
        totals.push((other.to_string(), remainder));
    }
    totals
        .into_iter()
        .enumerate()
        .map(|(index, (label, tokens))| UsageModelSlice {
            label,
            tokens,
            color: USAGE_MODEL_COLORS[index % USAGE_MODEL_COLORS.len()],
        })
        .collect()
}

fn usage_model_gradient(slices: &[UsageModelSlice]) -> String {
    let total = slices.iter().map(|slice| slice.tokens.max(0)).sum::<i64>();
    if total <= 0 {
        return "var(--bg-sunken)".into();
    }
    let mut start = 0.0;
    let segments = slices
        .iter()
        .map(|slice| {
            let end = start + slice.tokens.max(0) as f64 / total as f64 * 100.0;
            let segment = format!("{} {start:.3}% {end:.3}%", slice.color);
            start = end;
            segment
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("conic-gradient({segments})")
}

#[derive(Clone)]
struct UsageToolRankRow {
    kind: String,
    name: String,
    calls: i64,
    color: &'static str,
}

fn usage_tool_rank_rows(rows: &[ToolCallUsage], other: &str) -> Vec<UsageToolRankRow> {
    let mut totals = rows
        .iter()
        .filter(|row| row.calls > 0 && (row.kind == "skill" || row.kind == "mcp"))
        .map(|row| (row.kind.clone(), row.name.clone(), row.calls))
        .collect::<Vec<_>>();
    totals.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.cmp(&right.1))
    });
    if totals.len() > 10 {
        let remainder = totals.drain(9..).map(|(_, _, calls)| calls).sum();
        totals.push(("other".into(), other.to_string(), remainder));
    }
    totals
        .into_iter()
        .enumerate()
        .map(|(index, (kind, name, calls))| UsageToolRankRow {
            kind,
            name,
            calls,
            color: USAGE_MODEL_COLORS[index % USAGE_MODEL_COLORS.len()],
        })
        .collect()
}

fn usage_summary_view(loc: Locale, totals: (i64, i64, i64, i64)) -> impl IntoView {
    let tokens = |value: i64| crate::fmt_tokens(value.max(0) as u64);
    view! {
        <div class="usage-summary">
            {[
                ("settings.usage.input", totals.0),
                ("settings.usage.output", totals.1),
                ("settings.usage.reasoning", totals.2),
                ("settings.usage.cached", totals.3),
            ].into_iter().map(|(key, value)| view! {
                <div class="usage-tile">
                    <span class="usage-tile-value">{tokens(value)}</span>
                    <span class="usage-tile-label">{t(loc, key)}</span>
                </div>
            }).collect_view()}
        </div>
    }
}

#[cfg(test)]
mod usage_dashboard_tests {
    use super::*;

    fn days(first_week: i64, second_week: i64) -> Vec<TokenUsageDay> {
        (0..14)
            .map(|index| TokenUsageDay {
                date: format!("2026-07-{:02}", index + 1),
                tokens: if index == 6 {
                    first_week
                } else if index == 13 {
                    second_week
                } else {
                    0
                },
                future: false,
            })
            .collect()
    }

    #[test]
    fn activity_modes_keep_daily_values_and_aggregate_weeks() {
        let days = days(10, 30);
        let daily = usage_activity_cells(&days, UsageActivityMode::Daily);
        assert_eq!(daily.len(), 14);
        assert_eq!(daily[6].tokens, 10);
        assert!(daily[13].level > daily[6].level);

        let weekly = usage_activity_cells(&days, UsageActivityMode::Weekly);
        assert_eq!(weekly[..7].iter().filter(|cell| cell.level > 0).count(), 3);
        assert_eq!(weekly[7..].iter().filter(|cell| cell.level > 0).count(), 7);

        let cumulative = usage_activity_cells(&days, UsageActivityMode::Cumulative);
        assert_eq!(cumulative[0].tokens, 10);
        assert_eq!(cumulative[7].tokens, 40);
    }

    #[test]
    fn model_pie_caps_a_long_tail_as_other() {
        let rows = (1..=9)
            .map(|index| ModelTokenUsage {
                model: format!("model-{index}"),
                tokens: index,
            })
            .collect::<Vec<_>>();
        let slices = usage_model_slices(&rows, &[], "Unknown", "Other");
        assert_eq!(slices.len(), 8);
        assert_eq!(slices.last().unwrap().label, "Other");
        assert_eq!(slices.last().unwrap().tokens, 3);
        assert!(usage_model_gradient(&slices).starts_with("conic-gradient("));
    }

    #[test]
    fn tool_rank_keeps_skill_and_mcp_and_caps_tail() {
        let mut rows = vec![
            ToolCallUsage {
                kind: "skill".into(),
                name: "bear-support".into(),
                calls: 5,
            },
            ToolCallUsage {
                kind: "mcp".into(),
                name: "pubmed_search".into(),
                calls: 3,
            },
            ToolCallUsage {
                kind: "shell".into(),
                name: "shell".into(),
                calls: 9,
            },
        ];
        rows.extend((1..=10).map(|index| ToolCallUsage {
            kind: "mcp".into(),
            name: format!("tool-{index}"),
            calls: 1,
        }));
        let ranked = usage_tool_rank_rows(&rows, "Other");
        assert_eq!(ranked.len(), 10);
        assert_eq!(ranked[0].name, "bear-support");
        assert_eq!(ranked[0].kind, "skill");
        assert_eq!(ranked.last().unwrap().name, "Other");
        assert_eq!(ranked.last().unwrap().calls, 3);
    }
}

fn valid_sha256(value: &str) -> bool {
    let value = value.trim();
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn settings_provider_value(provider: &str) -> &'static str {
    match provider.trim() {
        "anthropic" => "anthropic",
        "gemini" | "google" | "google_gemini" | "google-gemini" => "gemini",
        "openai_responses" | "openai-responses" | "responses" => "openai_responses",
        "openai_codex" | "openai-codex" | "codex" => "openai_codex",
        "openai_chatgpt" | "openai-chatgpt" | "chatgpt" => "openai_chatgpt",
        "xai_oauth" | "xai-oauth" | "grok_oauth" => "xai_oauth",
        _ => "openai",
    }
}

/// Subscription sign-in form for Sign in with ChatGPT, legacy ChatGPT (Codex)
/// and SuperGrok (xAI).
#[derive(Clone)]
struct CodexLoginForm {
    /// `chatgpt`, `codex` or `xai`; sent to the login commands as `provider`.
    provider: String,
    method: String,
    login_id: String,
    url: String,
    user_code: String,
    verification_uri: String,
    redirect: String,
    model: String,
    label: String,
    status: String,
    message: String,
    account_id: String,
    profile_id: String,
    saved_account: String,
    save_error: String,
    account_only: bool,
}

fn is_subscription_provider(provider: &str) -> bool {
    matches!(
        settings_provider_value(provider),
        "openai_codex" | "openai_chatgpt" | "xai_oauth"
    )
}

/// Wisp owns the endpoint and request options of these subscriptions.
fn is_managed_subscription(provider: &str) -> bool {
    matches!(
        settings_provider_value(provider),
        "openai_codex" | "openai_chatgpt"
    )
}

fn blank_codex_login(provider: &str, profile_id: &str, model: &str, label: &str) -> CodexLoginForm {
    let xai = provider == "xai";
    CodexLoginForm {
        provider: provider.into(),
        method: if xai { "device" } else { "browser" }.into(),
        login_id: String::new(),
        url: String::new(),
        user_code: String::new(),
        verification_uri: String::new(),
        redirect: String::new(),
        model: if !model.trim().is_empty() {
            model.to_string()
        } else if xai {
            "grok-4.6".into()
        } else {
            "gpt-6.1-sol".into()
        },
        label: label.to_string(),
        status: "idle".into(),
        message: String::new(),
        account_id: String::new(),
        profile_id: profile_id.to_string(),
        saved_account: String::new(),
        save_error: String::new(),
        account_only: true,
    }
}

/// Sign in with ChatGPT and xAI replace the flow-specific Codex strings; the
/// rest are shared.
fn login_key(provider: &str, codex_key: &'static str) -> &'static str {
    if provider == "chatgpt" {
        return match codex_key {
            "codex.login.desc" => "chatgpt.login.desc",
            "codex.login.label_ph" => "chatgpt.login.label_ph",
            "codex.login.browser_hint" => "chatgpt.login.browser_hint",
            "codex.login.paste" => "chatgpt.login.paste",
            "codex.login.paste_ph" => "chatgpt.login.paste_ph",
            other => other,
        };
    }
    if provider != "xai" {
        return codex_key;
    }
    match codex_key {
        "codex.login.title" => "xai.login.title",
        "codex.login.desc" => "xai.login.desc",
        "codex.login.label_ph" => "xai.login.label_ph",
        "codex.login.device_hint" => "xai.login.device_hint",
        "codex.login.use_saved" => "xai.login.use_saved",
        "codex.login.waiting" => "xai.login.waiting",
        "codex.login.saved_hint" => "xai.login.saved_hint",
        other => other,
    }
}

fn schedule_codex_poll(
    login_id: String,
    generation: u64,
    codex_login: RwSignal<Option<CodexLoginForm>>,
    codex_poll_gen: RwSignal<u64>,
) {
    set_timeout(
        move || {
            if codex_poll_gen.get_untracked() != generation {
                return;
            }
            spawn_local(async move {
                if codex_poll_gen.get_untracked() != generation {
                    return;
                }
                let arg = to_value(&serde_json::json!({ "loginId": login_id })).unwrap();
                match invoke_checked("codex_login_status", arg).await {
                    Ok(value) => {
                        let Ok(status) = serde_wasm_bindgen::from_value::<serde_json::Value>(value)
                        else {
                            return;
                        };
                        let state = status
                            .get("status")
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                            .to_string();
                        let message = status
                            .get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                            .to_string();
                        let account = status
                            .get("account_id")
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                            .to_string();
                        if codex_poll_gen.get_untracked() != generation {
                            return;
                        }
                        let still = codex_login
                            .get_untracked()
                            .is_some_and(|form| form.login_id == login_id);
                        if !still {
                            return;
                        }
                        codex_login.update(|form| {
                            if let Some(form) = form {
                                form.status = state.clone();
                                form.message = message;
                                form.account_id = account;
                            }
                        });
                        if state == "pending" {
                            schedule_codex_poll(login_id, generation, codex_login, codex_poll_gen);
                        }
                    }
                    Err(error) => {
                        if codex_poll_gen.get_untracked() != generation {
                            return;
                        }
                        codex_login.update(|form| {
                            if let Some(form) = form {
                                form.status = "error".into();
                                form.message = js_error_text(error);
                            }
                        });
                    }
                }
            });
        },
        std::time::Duration::from_millis(1200),
    );
}

fn codex_login_pane(
    locale: RwSignal<Locale>,
    codex_login: RwSignal<Option<CodexLoginForm>>,
    codex_poll_gen: RwSignal<u64>,
    models: RwSignal<Vec<ModelProfile>>,
    settings_busy: RwSignal<bool>,
    close_settings_subpage: Callback<()>,
) -> impl IntoView {
    let cancel_attempt = Callback::new(move |_: ()| {
        codex_poll_gen.update(|generation| *generation += 1);
        if let Some(form) = codex_login.get_untracked() {
            let login_id = form.login_id.clone();
            let mut reset =
                blank_codex_login(&form.provider, &form.profile_id, &form.model, &form.label);
            reset.account_only = form.account_only;
            reset.method = form.method;
            reset.saved_account = form.saved_account;
            codex_login.set(Some(reset));
            if !login_id.is_empty() {
                spawn_local(async move {
                    let _ = invoke_checked(
                        "cancel_codex_login",
                        to_value(&serde_json::json!({"loginId": login_id})).unwrap(),
                    )
                    .await;
                });
            }
        }
    });
    let start = move |_| {
        let Some(form) = codex_login.get_untracked() else {
            return;
        };
        if form.status == "pending" {
            return;
        }
        cancel_attempt.call(());
        let method = form.method.clone();
        let provider = form.provider.clone();
        codex_login.update(|form| {
            if let Some(form) = form {
                form.status = "pending".into();
                form.message.clear();
                form.login_id.clear();
            }
        });
        let generation = codex_poll_gen.get_untracked() + 1;
        codex_poll_gen.set(generation);
        spawn_local(async move {
            let arg =
                to_value(&serde_json::json!({ "method": method, "provider": provider })).unwrap();
            match invoke_checked("start_codex_login", arg).await {
                Ok(value) => {
                    let Ok(challenge) = serde_wasm_bindgen::from_value::<serde_json::Value>(value)
                    else {
                        return;
                    };
                    let login_id = challenge
                        .get("login_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    if codex_poll_gen.get_untracked() != generation {
                        let _ = invoke_checked(
                            "cancel_codex_login",
                            to_value(&serde_json::json!({"loginId": login_id})).unwrap(),
                        )
                        .await;
                        return;
                    }
                    let url = challenge
                        .get("url")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    let user_code = challenge
                        .get("user_code")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    let verification_uri = challenge
                        .get("verification_uri")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    let message = challenge
                        .get("message")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    codex_login.update(|form| {
                        if let Some(form) = form {
                            form.login_id = login_id.clone();
                            form.url = url.clone();
                            form.user_code = user_code;
                            form.verification_uri = verification_uri;
                            form.status = "pending".into();
                            form.message = message;
                        }
                    });
                    // xAI's device URL already carries the code, so open it too.
                    if (method == "browser" || provider == "xai") && !url.is_empty() {
                        open_external_url(url);
                    }
                    schedule_codex_poll(login_id, generation, codex_login, codex_poll_gen);
                }
                Err(error) => {
                    if codex_poll_gen.get_untracked() != generation {
                        return;
                    }
                    codex_login.update(|form| {
                        if let Some(form) = form {
                            form.status = "error".into();
                            form.message = js_error_text(error);
                        }
                    });
                }
            }
        });
    };
    let submit_redirect = move |_| {
        let Some(form) = codex_login.get_untracked() else {
            return;
        };
        let login_id = form.login_id.clone();
        let redirect = form.redirect.clone();
        if login_id.is_empty() || redirect.trim().is_empty() {
            return;
        }
        let generation = codex_poll_gen.get_untracked();
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({
                "loginId": login_id,
                "redirect": redirect,
            }))
            .unwrap();
            match invoke_checked("submit_codex_login_redirect", arg).await {
                Ok(value) => {
                    if codex_poll_gen.get_untracked() != generation {
                        return;
                    }
                    if let Ok(status) = serde_wasm_bindgen::from_value::<serde_json::Value>(value) {
                        codex_login.update(|form| {
                            if let Some(form) = form {
                                form.status = status
                                    .get("status")
                                    .and_then(|value| value.as_str())
                                    .unwrap_or("error")
                                    .to_string();
                                form.message = status
                                    .get("message")
                                    .and_then(|value| value.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                form.account_id = status
                                    .get("account_id")
                                    .and_then(|value| value.as_str())
                                    .unwrap_or("")
                                    .to_string();
                            }
                        });
                    }
                }
                Err(error) => {
                    if codex_poll_gen.get_untracked() != generation {
                        return;
                    }
                    codex_login.update(|form| {
                        if let Some(form) = form {
                            form.status = "error".into();
                            form.message = js_error_text(error);
                        }
                    });
                }
            }
        });
    };
    let save = Callback::new(move |use_saved: bool| {
        let Some(form) = codex_login.get_untracked() else {
            return;
        };
        if settings_busy.get_untracked() {
            return;
        }
        let generation = codex_poll_gen.get_untracked();
        codex_login.update(|form| {
            if let Some(form) = form {
                form.save_error.clear();
            }
        });
        settings_busy.set(true);
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({
                "loginId": form.login_id,
                "model": form.model,
                "label": form.label,
                "profileId": form.profile_id,
                "useSaved": use_saved,
                "provider": form.provider,
                "accountOnly": form.account_only,
            }))
            .unwrap();
            match invoke_checked("save_codex_login", arg).await {
                Ok(value) => {
                    if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<ModelProfile>>(value) {
                        models.set(list);
                    }
                    if codex_poll_gen.get_untracked() == generation {
                        codex_poll_gen.update(|generation| *generation += 1);
                        codex_login.set(None);
                    }
                    settings_busy.set(false);
                }
                Err(error) => {
                    settings_busy.set(false);
                    if codex_poll_gen.get_untracked() != generation {
                        return;
                    }
                    codex_login.update(|form| {
                        if let Some(form) = form {
                            form.save_error = js_error_text(error);
                        }
                    });
                    settings_busy.set(false);
                }
            }
        });
    });
    let provider = move || {
        codex_login
            .get()
            .map(|form| form.provider)
            .unwrap_or_default()
    };
    view! {
        <div class="settings-pane settings-pane-subpage" data-testid="codex-login-form">
            <div class="conn-form model-form subscription-login">
                <Show when=move || codex_login.get().is_some_and(|f| f.account_only)>
                <h3>{move || t(locale.get(), "subscriptions.sign_in")}</h3>
                <p class="hint">{move || t(locale.get(), login_key(&provider(), "codex.login.desc"))}</p>
                <div class="settings-form-grid">
                    <label style:display=move || if provider() == "codex" { "" } else { "none" }>{move || t(locale.get(), "codex.login.method")}
                        <select data-testid="codex-login-method" disabled=move || settings_busy.get() || codex_login.get().is_some_and(|f| f.status == "pending")
                            on:change=move |ev| {
                                let method = dom_value(&ev);
                                codex_login.update(|form| if let Some(form) = form {
                                    form.method = method;
                                });
                            }>
                            <option value="browser"
                                prop:selected=move || codex_login.get().is_some_and(|form| form.method == "browser")>
                                {move || t(locale.get(), "codex.login.browser")}
                            </option>
                            <option value="device"
                                prop:selected=move || codex_login.get().is_some_and(|form| form.method == "device")>
                                {move || t(locale.get(), "codex.login.device")}
                            </option>
                        </select>
                    </label>
                </div>
                <p class="hint">{move || t(locale.get(), if codex_login.get().is_some_and(|form| form.method == "device") {
                    login_key(&provider(), "codex.login.device_hint")
                } else {
                    login_key(&provider(), "codex.login.browser_hint")
                })}</p>
                {move || codex_login.get().filter(|form| !form.saved_account.is_empty()).map(|form| view! {
                    <p class="subscription-status" data-testid="codex-saved-account">{t(locale.get(), if form.provider == "codex" { "subscriptions.active_account" } else { "subscriptions.signed_in" })}" · "{form.saved_account}</p>
                })}
                <Show when=move || provider() == "codex">
                    <p class="hint" data-testid="codex-add-account-hint">{move || t(locale.get(), "subscriptions.add_account_hint")}</p>
                </Show>
                {move || {
                    let form = codex_login.get();
                    let code = form.as_ref().map(|form| form.user_code.clone()).unwrap_or_default();
                    let url = form.as_ref().map(|form| form.url.clone()).unwrap_or_default();
                    let pending = form.as_ref().is_some_and(|form| form.status == "pending");
                    let show_code = pending && !code.is_empty();
                    let show_url = pending && !url.is_empty();
                    view! {
                        <div>
                            {show_code.then(|| view! {
                                <p data-testid="codex-user-code"><strong>{t(locale.get(), "codex.login.code")}</strong>" "{code}</p>
                            })}
                            {show_url.then(|| {
                                let href = url.clone();
                                view! {
                                    <p><button type="button" class="linklike" data-testid="codex-open-url"
                                        on:click=move |_| open_external_url(href.clone())>
                                        {t(locale.get(), "codex.login.url")}
                                    </button></p>
                                }
                            })}
                        </div>
                    }
                }}
                <Show when=move || codex_login.get().is_some_and(|form| form.method == "browser" && !form.login_id.is_empty() && form.status != "success")>
                    <details class="subscription-manual"><summary>{move || t(locale.get(), "codex.login.manual")}</summary>
                    <label class="span-2">{move || t(locale.get(), login_key(&provider(), "codex.login.paste"))}
                        <input data-testid="codex-login-redirect"
                            prop:value=move || codex_login.get().map(|form| form.redirect).unwrap_or_default()
                            placeholder=move || t(locale.get(), login_key(&provider(), "codex.login.paste_ph"))
                            on:input=move |ev| {
                                let redirect = event_target_value(&ev);
                                codex_login.update(|form| if let Some(form) = form { form.redirect = redirect; });
                            } />
                    </label>
                    <button type="button" class="btn-primary" data-testid="codex-submit-redirect" on:click=submit_redirect>
                        {move || t(locale.get(), "codex.login.submit")}
                    </button>
                    </details>
                </Show>
                {move || {
                    let form = codex_login.get();
                    let message = form.as_ref().map(|form| form.message.clone()).unwrap_or_default();
                    let ok = form.as_ref().is_some_and(|form| form.status == "success");
                    let save_error = form.as_ref().map(|form| form.save_error.clone()).unwrap_or_default();
                    let failed = !save_error.is_empty() || form.as_ref().is_some_and(|form| form.status == "error");
                    let pending = form.as_ref().is_some_and(|form| form.status == "pending");
                    let message = if !save_error.is_empty() { save_error } else if ok { t(locale.get(), "codex.login.ready") } else if pending && !message.starts_with("Could not") { t(locale.get(), "codex.login.pending") } else { message };
                    (!message.is_empty()).then(|| view! {
                        <div class="settings-status" class:ok=move || ok && !failed class:fail=failed role="status" data-testid="codex-login-message">{message}</div>
                    })
                }}
                <div class="row settings-footer">
                    <button type="button" disabled=move || settings_busy.get()
                        on:click=move |_| close_settings_subpage.call(())>
                        {move || t(locale.get(), "settings.cancel")}
                    </button>
                    <button type="button" data-testid="codex-login-start" disabled=move || {
                        settings_busy.get() || codex_login.get().is_some_and(|form| form.status == "pending")
                    } on:click=start>
                        {move || t(locale.get(), if codex_login.get().is_some_and(|form| form.status == "pending") {
                            login_key(&provider(), "codex.login.waiting")
                        } else if codex_login.get().is_some_and(|form| form.status == "success" || (form.provider != "codex" && !form.saved_account.is_empty())) {
                            "codex.login.again"
                        } else {
                            "codex.login.start"
                        })}
                    </button>
                    <Show when=move || codex_login.get().is_some_and(|form| form.status == "pending")>
                        <button type="button" data-testid="codex-cancel-attempt" on:click=move |_| cancel_attempt.call(())>{move || t(locale.get(), "codex.login.cancel_attempt")}</button>
                    </Show>
                    <Show when=move || codex_login.get().is_some_and(|form| form.status == "success")>
                        <button type="button" class="primary" data-testid="codex-login-save"
                            disabled=move || settings_busy.get()
                            aria-busy=move || settings_busy.get().to_string()
                            on:click=move |_| save.call(false)>
                            {move || t(locale.get(), if settings_busy.get() { "subscriptions.saving_account" } else { "subscriptions.save_account" })}
                        </button>
                    </Show>
                </div>
                </Show>
                <Show when=move || codex_login.get().is_some_and(|form| !form.account_only)>
                    <section class="subscription-model-step">
                        <h3>{move || t(locale.get(), "subscriptions.add_model")}</h3><p class="hint">{move || t(locale.get(), "subscriptions.managed")}</p>
                        <div class="settings-form-grid">
                    <label class="span-2">{move || t(locale.get(), "settings.model")}
                        <input data-testid="codex-login-model"
                            prop:value=move || codex_login.get().map(|form| form.model).unwrap_or_default()
                            on:input=move |ev| {
                                let model = event_target_value(&ev);
                                codex_login.update(|form| if let Some(form) = form { form.model = model; });
                            } />
                    </label>
                    <label class="span-2">{move || t(locale.get(), "settings.label")}
                        <input data-testid="codex-login-label"
                            prop:value=move || codex_login.get().map(|form| form.label).unwrap_or_default()
                            placeholder=move || t(locale.get(), login_key(&provider(), "codex.login.label_ph"))
                            on:input=move |ev| {
                                let label = event_target_value(&ev);
                                codex_login.update(|form| if let Some(form) = form { form.label = label; });
                            } />
                    </label>
                        </div>
                        {move || codex_login.get().filter(|f| !f.save_error.is_empty()).map(|f| view! { <div class="settings-status fail" data-testid="subscription-save-error">{f.save_error}</div> })}
                        <div class="row settings-footer">
                            <button type="button" on:click=move |_| close_settings_subpage.call(())>{move || t(locale.get(), "settings.cancel")}</button>
                            <button type="button" class="primary" data-testid="codex-login-save" disabled=move || settings_busy.get() || codex_login.get().is_none_or(|form| form.model.trim().is_empty() || form.saved_account.is_empty())
                                on:click=move |_| save.call(codex_login.get_untracked().is_some_and(|form| form.status != "success"))>
                                {move || t(locale.get(), "codex.login.save")}
                            </button>
                        </div>
                    </section>
                </Show>
            </div>
        </div>
    }
}

/// Compact time until a quota window resets.
fn reset_in(seconds: i64, locale: Locale) -> String {
    let minutes = (seconds.max(0) + 59) / 60;
    let (days, hours, mins) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    let (d, h, m, sep) = match locale {
        Locale::Zh => ("天", "小时", "分钟", ""),
        Locale::En => ("d", "h", "m", " "),
    };
    match (days, hours) {
        (0, 0) => format!("{mins}{m}"),
        (0, _) => format!("{hours}{h}{sep}{mins}{m}"),
        _ => format!("{days}{d}{sep}{hours}{h}"),
    }
}

fn usage_window_label(window_seconds: i64, locale: Locale) -> String {
    match window_seconds {
        s if s > 0 && s % 86_400 == 0 => tf(
            locale,
            "subscriptions.usage_days",
            &[("n", &(s / 86_400).to_string())],
        ),
        s if s > 0 => tf(
            locale,
            "subscriptions.usage_hours",
            &[("n", &((s + 1_799) / 3_600).max(1).to_string())],
        ),
        _ => t(locale, "subscriptions.usage_limit"),
    }
}

fn plan_label(plan: &str) -> String {
    let mut chars = plan.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn codex_usage_meter(locale: Locale, window: codex_login::CodexUsageWindow) -> impl IntoView {
    let used = window.used_percent.round().clamp(0.0, 100.0) as u32;
    let label = usage_window_label(window.window_seconds, locale);
    let now = (js_sys::Date::now() / 1000.0) as i64;
    let reset = (window.reset_at > 0).then(|| {
        tf(
            locale,
            "subscriptions.usage_resets",
            &[("time", &reset_in(window.reset_at - now, locale))],
        )
    });
    view! {
        <div class="codex-usage-meter" class:warn={used >= 80} class:full={used >= 100} data-testid="codex-usage-meter">
            <span class="codex-usage-label">{label.clone()}</span>
            <div class="codex-usage-bar" role="progressbar" aria-label=label
                aria-valuemin="0" aria-valuemax="100" aria-valuenow=used.to_string()>
                <span style:width=format!("{used}%")></span>
            </div>
            <span class="codex-usage-value">
                {tf(locale, "subscriptions.usage_used", &[("n", &used.to_string())])}
                {reset.map(|reset| format!(" · {reset}"))}
            </span>
        </div>
    }
}

/// Saved ChatGPT accounts with their quota; one is active for every ChatGPT model.
#[allow(clippy::too_many_arguments)]
fn codex_accounts_panel(
    locale: RwSignal<Locale>,
    accounts: RwSignal<Vec<codex_login::CodexAccount>>,
    usage: RwSignal<HashMap<String, Result<codex_login::CodexAccountUsage, String>>>,
    message: RwSignal<Option<(bool, String)>>,
    settings_busy: RwSignal<bool>,
    delete_confirm: RwSignal<Option<DeleteConfirm>>,
    load_usage: Callback<Vec<String>>,
) -> impl IntoView {
    let switch = move |account_id: String| {
        if settings_busy.get_untracked() {
            return;
        }
        settings_busy.set(true);
        message.set(None);
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "accountId": account_id })).unwrap();
            match invoke_checked("switch_codex_account", arg)
                .await
                .map_err(js_error_text)
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<Vec<codex_login::CodexAccount>>(value)
                        .map_err(|error| error.to_string())
                }) {
                Ok(list) => accounts.set(list),
                Err(error) => message.set(Some((false, error))),
            }
            settings_busy.set(false);
        });
    };
    let all_ids = move || {
        accounts
            .get_untracked()
            .into_iter()
            .map(|account| account.account_id)
            .collect::<Vec<_>>()
    };
    view! {
        <section class="codex-accounts" data-testid="codex-accounts">
            <Show when=move || !accounts.get().is_empty()>
                <div class="codex-accounts-heading">
                    <h4>{move || tf(locale.get(), "subscriptions.accounts", &[("n", &accounts.get().len().to_string())])}</h4>
                    <button type="button" class="codex-usage-refresh" data-testid="codex-usage-refresh"
                        on:click=move |_| load_usage.call(all_ids())>
                        {compose_icon("refresh")}
                        <span>{move || t(locale.get(), "subscriptions.usage_refresh")}</span>
                    </button>
                </div>
            </Show>
            {move || message.get().map(|(ok, text)| view! {
                <div class="settings-status" class:ok=ok class:fail=!ok role="status" data-testid="codex-accounts-message">{text}</div>
            })}
            <For each=move || accounts.get() key=|account| (account.account_id.clone(), account.active, account.email.clone(), account.plan_type.clone()) let:account>
                {
                    let id = account.account_id.clone();
                    let title = if account.email.is_empty() { account.account_id.clone() } else { account.email.clone() };
                    let subtitle = (!account.email.is_empty()).then(|| account.account_id.clone());
                    let plan = plan_label(&account.plan_type);
                    let pick = id.clone();
                    let remove = (id.clone(), title.clone());
                    let usage_id = id.clone();
                    view! {
                        <div class="codex-account-row" class:active=account.active data-testid="codex-account" data-account-id=id.clone()>
                            <div class="codex-account-main">
                                <div class="codex-account-title">
                                    <strong>{title}</strong>
                                    {(!plan.is_empty()).then(|| view! { <span class="codex-account-plan">{plan}</span> })}
                                    {account.active.then(|| view! {
                                        <span class="settings-model-default" data-testid="codex-account-active">{move || t(locale.get(), "subscriptions.active_account")}</span>
                                    })}
                                </div>
                                {subtitle.map(|subtitle| view! { <span class="hint codex-account-id">{subtitle}</span> })}
                                {move || match usage.get().get(&usage_id).cloned() {
                                    None => view! { <p class="hint" data-testid="codex-usage-loading">{t(locale.get(), "subscriptions.usage_loading")}</p> }.into_view(),
                                    Some(Err(error)) => view! { <p class="settings-status fail" data-testid="codex-usage-error">{error}</p> }.into_view(),
                                    Some(Ok(report)) => {
                                        let loc = locale.get();
                                        let windows: Vec<_> = [report.primary, report.secondary].into_iter().flatten().collect();
                                        view! {
                                            <div class="codex-usage" data-testid="codex-usage">
                                                {report.limit_reached.then(|| view! { <span class="codex-limit-badge" data-testid="codex-limit-reached">{t(loc, "subscriptions.limit_reached")}</span> })}
                                                {windows.is_empty().then(|| view! { <p class="hint">{t(loc, "subscriptions.usage_none")}</p> })}
                                                {windows.into_iter().map(|window| codex_usage_meter(loc, window)).collect_view()}
                                            </div>
                                        }.into_view()
                                    }
                                }}
                            </div>
                            <div class="codex-account-actions">
                                {(!account.active).then(|| view! {
                                    <button type="button" data-testid="codex-account-use" disabled=move || settings_busy.get()
                                        on:click=move |_| switch(pick.clone())>
                                        {move || t(locale.get(), "subscriptions.switch_account")}
                                    </button>
                                })}
                                <button type="button" class="codex-account-remove" data-testid="codex-account-remove"
                                    disabled=move || settings_busy.get()
                                    title=move || t(locale.get(), "subscriptions.remove_account")
                                    aria-label=move || t(locale.get(), "subscriptions.remove_account")
                                    on:click=move |_| delete_confirm.set(Some(DeleteConfirm::CodexAccount { id: remove.0.clone(), label: remove.1.clone() }))>
                                    {compose_icon("trash")}
                                </button>
                            </div>
                        </div>
                    }
                }
            </For>
        </section>
    }
}

/// Fill documented limits from the baked model catalog (models.dev, compiled
/// in by build.rs). Exact id match only — a family id never absorbs a longer
/// sibling (`kimi-k3` vs `k3-256k`). Unknown models keep whatever the form
/// already has; the backend clamps authoritatively on save regardless of what
/// this preview does.
fn apply_catalog_limits(
    model_form: RwSignal<Option<ModelForm>>,
    catalog_limits: RwSignal<Option<CatalogEntryDto>>,
) {
    // A stale entry must never survive a model edit.
    catalog_limits.set(None);
    let Some(current) = model_form.get() else {
        return;
    };
    if current.is_image_model() {
        return;
    }
    let (provider, api_url, model) = (
        current.provider,
        join_api_url(&current.api_url, &current.endpoint_suffix),
        current.model,
    );
    if model.trim().is_empty()
        || is_image_generation_model(&model)
        || is_video_generation_model(&model)
    {
        return;
    }
    spawn_local(async move {
        let args = to_value(&serde_json::json!({
            "provider": provider,
            "apiUrl": api_url,
            "model": model,
        }))
        .unwrap();
        let dto = invoke_checked("model_catalog_lookup", args)
            .await
            .ok()
            .and_then(|v| serde_wasm_bindgen::from_value::<Option<CatalogEntryDto>>(v).ok())
            .flatten();
        // Don't clobber edits made while the lookup was in flight.
        if model_form
            .get()
            .map_or(true, |f| !f.model.trim().eq_ignore_ascii_case(model.trim()))
        {
            return;
        }
        if let Some(dto) = dto {
            model_form.update(|o| {
                if let Some(o) = o {
                    o.max_tokens = dto.max_tokens;
                    o.context_window = dto.context_window;
                }
            });
            catalog_limits.set(Some(dto));
        }
    });
}

/// One-click presets for popular API providers (#334):
/// (label, api_url, model). Model suggestions are optional; OpenCode leaves
/// model selection to the user so the preset does not track its model catalog.
/// The "Coding" entries are the monthly coding-plan endpoints — those
/// subscription keys only work there, not on the pay-per-token URLs.
const MODEL_PRESETS: [(&str, &str, &str); 6] = [
    ("OpenCode", "https://opencode.ai/zen/go/v1", ""),
    ("Kimi", "https://api.moonshot.cn/v1", "kimi-k3"),
    ("GLM", "https://open.bigmodel.cn/api/paas/v4", "glm-5"),
    ("DeepSeek", "https://api.deepseek.com", "deepseek-v4-flash"),
    (
        "Kimi Coding",
        "https://api.kimi.com/coding/v1",
        "kimi-coding",
    ),
    (
        "GLM Coding",
        "https://open.bigmodel.cn/api/coding/paas/v4",
        "glm-5.2",
    ),
];

fn appearance_palette_options(dark: bool) -> [(&'static str, &'static str); 5] {
    if dark {
        [
            ("charcoal", "Wisp Charcoal"),
            ("codex", "Codex"),
            ("github", "GitHub Dark"),
            ("catppuccin", "Catppuccin Mocha"),
            ("gruvbox", "Gruvbox"),
        ]
    } else {
        [
            ("paper", "Wisp Paper"),
            ("codex", "Codex"),
            ("github", "GitHub"),
            ("catppuccin", "Catppuccin Latte"),
            ("everforest", "Everforest"),
        ]
    }
}

fn appearance_palette_meta(
    dark: bool,
    palette: &str,
) -> (&'static str, &'static str, &'static str) {
    match (dark, palette) {
        (false, "codex") => ("#2563EB", "#F4F6F8", "#172033"),
        (false, "github") => ("#0969DA", "#F6F8FA", "#1F2328"),
        (false, "catppuccin") => ("#8839EF", "#EFF1F5", "#4C4F69"),
        (false, "everforest") => ("#3A8F6B", "#F4F0D9", "#2F383E"),
        (true, "codex") => ("#7C8CFF", "#202123", "#F3F4F6"),
        (true, "github") => ("#58A6FF", "#0D1117", "#F0F6FC"),
        (true, "catppuccin") => ("#CBA6F7", "#1E1E2E", "#CDD6F4"),
        (true, "gruvbox") => ("#D79921", "#282828", "#EBDBB2"),
        (true, _) => ("#2DA898", "#171614", "#EBE8E2"),
        _ => ("#0D9488", "#FAF9F6", "#141413"),
    }
}

#[derive(Clone, Copy)]
pub(super) struct SettingsViewState {
    pub(super) locale: RwSignal<Locale>,
    pub(super) theme_mode: RwSignal<String>,
    pub(super) light_palette: RwSignal<String>,
    pub(super) dark_palette: RwSignal<String>,
    pub(super) ui_font_size: RwSignal<u16>,
    pub(super) code_font_size: RwSignal<u16>,
    pub(super) ui_font_family: RwSignal<String>,
    pub(super) code_font_family: RwSignal<String>,
    pub(super) selection_popup_enabled: RwSignal<bool>,
    pub(super) send_with_modifier: RwSignal<bool>,
    pub(super) custom_css: RwSignal<String>,
    pub(super) update_check_enabled: RwSignal<bool>,
    pub(super) show_settings: RwSignal<bool>,
    pub(super) settings_section: RwSignal<String>,
    pub(super) open_conn_key: RwSignal<Option<String>>,
    pub(super) channels_open: RwSignal<Option<String>>,
    pub(super) connectors: RwSignal<Option<ConnectorsView>>,
    pub(super) model_form: RwSignal<Option<ModelForm>>,
    pub(super) model_catalog_limits: RwSignal<Option<CatalogEntryDto>>,
    pub(super) conn_form: RwSignal<Option<ConnForm>>,
    pub(super) memory_selected: RwSignal<Option<String>>,
    pub(super) specialist_form: RwSignal<Option<Specialist>>,
    pub(super) specialist_transfer: RwSignal<Option<SpecialistTransfer>>,
    pub(super) settings: RwSignal<Settings>,
    pub(super) bootstrap: RwSignal<Option<BootstrapStatus>>,
    pub(super) settings_message: RwSignal<Option<(bool, String)>>,
    pub(super) settings_busy: RwSignal<bool>,
    pub(super) model_form_open: Memo<bool>,
    pub(super) model_form_key: RwSignal<String>,
    pub(super) models: RwSignal<Vec<ModelProfile>>,
    pub(super) model_form_msg: RwSignal<Option<(bool, String)>>,
    pub(super) show_acp_agents: RwSignal<bool>,
    pub(super) acp_agents: RwSignal<Vec<AcpAgentProfile>>,
    pub(super) active_acp_agent_id: RwSignal<Option<String>>,
    pub(super) acp_form: RwSignal<Option<AcpAgentProfile>>,
    pub(super) acp_form_msg: RwSignal<Option<(bool, String)>>,
    pub(super) acp_infos: RwSignal<HashMap<String, AcpAgentInfo>>,
    pub(super) specialists: RwSignal<Vec<Specialist>>,
    /// Global default subagent model profile id; "" follows the conversation.
    pub(super) subagent_model: RwSignal<String>,
    /// Set while Magpie overrides every HTTP model for this process.
    pub(super) magpie_model: RwSignal<Option<MagpieModelDto>>,
    pub(super) quick_actions: RwSignal<Vec<QuickAction>>,
    pub(super) workflow_templates: RwSignal<Vec<WorkflowTemplate>>,
    pub(super) workflow_studio: AgentPanelState,
    pub(super) selected_workflow_template: RwSignal<Option<String>>,
    pub(super) specialist_form_open: Memo<bool>,
    pub(super) memory_view: RwSignal<Option<MemoryView>>,
    pub(super) memory_editor: RwSignal<String>,
    pub(super) memory_msg: RwSignal<Option<(bool, String)>>,
    pub(super) skills_list: RwSignal<Vec<SkillRow>>,
    pub(super) skill_filter_tag: RwSignal<String>,
    pub(super) skills_search: RwSignal<String>,
    pub(super) skills_msg: RwSignal<Option<(bool, String)>>,
    pub(super) plugins_list: RwSignal<Vec<PluginRow>>,
    pub(super) plugins_msg: RwSignal<Option<(bool, String)>>,
    pub(super) plugin_install_open: RwSignal<bool>,
    pub(super) cred_status: RwSignal<HashMap<String, bool>>,
    pub(super) cred_inputs: RwSignal<HashMap<String, String>>,
    pub(super) custom_credentials: RwSignal<Vec<CustomCredentialStatus>>,
    pub(super) cred_msg: RwSignal<Option<(bool, String)>>,
    pub(super) approval_grants: RwSignal<Vec<ApprovalGrantRow>>,
    pub(super) conns_view: RwSignal<Option<ConnView>>,
    pub(super) conn_form_open: Memo<bool>,
    pub(super) conn_form_kind: Memo<String>,
    pub(super) conn_test_msg: RwSignal<Option<(bool, String)>>,
    pub(super) custom_conn_tools: RwSignal<HashMap<String, Vec<ConnectorTool>>>,
    pub(super) custom_conn_tools_loading: RwSignal<HashSet<String>>,
    pub(super) custom_conn_tool_errors: RwSignal<HashMap<String, String>>,
    pub(super) pet_status: RwSignal<PetStatus>,
    pub(super) ssh_hosts: RwSignal<Vec<SshHost>>,
    pub(super) execution_contexts: RwSignal<Vec<ExecutionContext>>,
    pub(super) default_execution_context: RwSignal<Option<String>>,
    pub(super) runtime_interpreter_form: RwSignal<Option<RuntimeInterpreterForm>>,
    pub(super) probing_context_id: RwSignal<Option<String>>,
    pub(super) delete_confirm: RwSignal<Option<DeleteConfirm>>,
    pub(super) auto_failure_analysis: RwSignal<AutoFailureAnalysisSettings>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnSecretKind {
    Env,
    Headers,
}

fn conn_secret_rows(form: &ConnForm, kind: ConnSecretKind) -> &[ConnSecretField] {
    match kind {
        ConnSecretKind::Env => &form.env,
        ConnSecretKind::Headers => &form.headers,
    }
}

fn conn_secret_rows_mut(form: &mut ConnForm, kind: ConnSecretKind) -> &mut Vec<ConnSecretField> {
    match kind {
        ConnSecretKind::Env => &mut form.env,
        ConnSecretKind::Headers => &mut form.headers,
    }
}

/// Keyed secret rows so typing a name/value does not remount the inputs.
#[component]
fn ConnSecretRows(
    conn_form: RwSignal<Option<ConnForm>>,
    kind: ConnSecretKind,
    #[prop(into)] disabled: MaybeSignal<bool>,
) -> impl IntoView {
    let locale = use_locale();
    view! {
        <For
            each=move || {
                conn_form.with(|form| {
                    form.as_ref()
                        .map(|form| {
                            conn_secret_rows(form, kind)
                                .iter()
                                .map(|row| row.row_id)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                })
            }
            key=|id| *id
            let:row_id
        >
            {
                let reveal = create_rw_signal(false);
                let value_ref = create_node_ref::<leptos::html::Input>();
                view! {
                    <div class="conn-secret-row" data-testid="conn-secret-row">
                        <input
                            data-testid="conn-secret-name"
                            autocomplete="off"
                            placeholder=move || match kind {
                                ConnSecretKind::Env => "NAME".to_string(),
                                ConnSecretKind::Headers => {
                                    if conn_form.with(|form| {
                                        form.as_ref().is_some_and(|form| form.auth == "oauth")
                                    }) {
                                        "X-Custom-Header".to_string()
                                    } else {
                                        "Authorization".to_string()
                                    }
                                }
                            }
                            prop:value=move || {
                                conn_form.with(|form| {
                                    form.as_ref()
                                        .and_then(|form| {
                                            conn_secret_rows(form, kind)
                                                .iter()
                                                .find(|row| row.row_id == row_id)
                                        })
                                        .map(|row| row.name.clone())
                                        .unwrap_or_default()
                                })
                            }
                            prop:disabled=move || disabled.get()
                            on:input=move |ev| {
                                let value = event_target_input(&ev).value();
                                conn_form.update(|form| if let Some(form) = form {
                                    if let Some(row) = conn_secret_rows_mut(form, kind)
                                        .iter_mut()
                                        .find(|row| row.row_id == row_id)
                                    {
                                        row.name = value;
                                    }
                                });
                            }
                        />
                        <div class="conn-secret-value">
                            <input
                                node_ref=value_ref
                                data-testid="conn-secret-value"
                                attr:type=move || if reveal.get() { "text" } else { "password" }
                                autocomplete="new-password"
                                placeholder=move || {
                                    let has_value = conn_form.with(|form| {
                                        form.as_ref()
                                            .and_then(|form| {
                                                conn_secret_rows(form, kind)
                                                    .iter()
                                                    .find(|row| row.row_id == row_id)
                                            })
                                            .map(|row| row.has_value)
                                            .unwrap_or(false)
                                    });
                                    if has_value {
                                        t(locale.get(), "conn.secret_keep").to_string()
                                    } else if kind == ConnSecretKind::Headers
                                        && conn_form.with(|form| {
                                            form.as_ref().is_some_and(|form| form.auth == "oauth")
                                        })
                                    {
                                        "value".to_string()
                                    } else if kind == ConnSecretKind::Headers {
                                        "Bearer token".to_string()
                                    } else {
                                        t(locale.get(), "conn.secret_value").to_string()
                                    }
                                }
                                prop:value=move || {
                                    conn_form.with(|form| {
                                        form.as_ref()
                                            .and_then(|form| {
                                                conn_secret_rows(form, kind)
                                                    .iter()
                                                    .find(|row| row.row_id == row_id)
                                            })
                                            .map(|row| row.value.clone())
                                            .unwrap_or_default()
                                    })
                                }
                                prop:disabled=move || disabled.get()
                                on:input=move |ev| {
                                    let value = event_target_input(&ev).value();
                                    conn_form.update(|form| if let Some(form) = form {
                                        if let Some(row) = conn_secret_rows_mut(form, kind)
                                            .iter_mut()
                                            .find(|row| row.row_id == row_id)
                                        {
                                            row.value = value;
                                        }
                                    });
                                }
                            />
                            <button
                                type="button"
                                class="conn-secret-reveal"
                                data-testid="conn-secret-reveal"
                                title=move || {
                                    t(
                                        locale.get(),
                                        if reveal.get() {
                                            "conn.secret_hide"
                                        } else {
                                            "conn.secret_show"
                                        },
                                    )
                                }
                                aria-label=move || {
                                    t(
                                        locale.get(),
                                        if reveal.get() {
                                            "conn.secret_hide"
                                        } else {
                                            "conn.secret_show"
                                        },
                                    )
                                }
                                aria-pressed=move || if reveal.get() { "true" } else { "false" }
                                prop:disabled=move || disabled.get()
                                on:click=move |_| {
                                    reveal.update(|on| *on = !*on);
                                    if let Some(input) = value_ref.get() {
                                        let _ = input.focus();
                                    }
                                }
                            >
                                {move || compose_icon(if reveal.get() { "eye-off" } else { "eye" })}
                            </button>
                        </div>
                        <button
                            type="button"
                            class="settings-list-remove"
                            data-testid="conn-secret-remove"
                            title=move || t(locale.get(), "conn.secret_remove")
                            aria-label=move || t(locale.get(), "conn.secret_remove")
                            prop:disabled=move || disabled.get()
                            on:click=move |_| conn_form.update(|form| if let Some(form) = form {
                                conn_secret_rows_mut(form, kind)
                                    .retain(|row| row.row_id != row_id);
                            })
                        >{compose_icon("close")}</button>
                    </div>
                }
            }
        </For>
    }
}

#[component]
fn ProjectApprovalSettings(
    locale: RwSignal<Locale>,
    connectors: RwSignal<Option<ConnectorsView>>,
) -> impl IntoView {
    let busy = create_rw_signal(false);
    let error = create_rw_signal(None::<String>);
    let scope = create_memo(move |_| {
        connectors.with(|view| {
            view.as_ref()
                .map(|view| view.scope.clone())
                .unwrap_or_else(|| "ask".into())
        })
    });
    let save = Callback::new(move |mode: &'static str| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({ "scope": mode })).unwrap();
            match invoke_checked("set_approval_scope", args).await {
                Ok(_) => connectors.update(|view| {
                    if let Some(view) = view {
                        view.scope = mode.into();
                    }
                }),
                Err(err) => {
                    error.try_set(Some(js_error_text(err)));
                }
            }
            busy.try_set(false);
        });
    });
    let button = move |mode: &'static str, label: &'static str| {
        view! {
            <button type="button" class=format!("approval-btn scope-seg scope-{mode}")
                class:active=move || scope.get() == mode
                aria-pressed=move || (scope.get() == mode).to_string()
                disabled=move || busy.get() || connectors.with(Option::is_none)
                on:click=move |_| save.call(mode)>{move || t(locale.get(), label)}</button>
        }
    };
    view! {
        <section class="project-approval-settings" data-testid="project-approval-settings"
            aria-label=move || t(locale.get(), "permissions.mode")>
            <div class="project-approval-row">
                <div class="project-approval-heading">
                    <span class="settings-list-title">{move || t(locale.get(), "permissions.mode")}</span>
                    <span class="settings-list-sub">{move || t(locale.get(), "permissions.mode.project")}</span>
                </div>
                <div class="approval-seg" role="group" aria-label=move || t(locale.get(), "permissions.mode")>
                    {button("ask", "permissions.mode.ask")}
                    {button("auto", "permissions.mode.auto")}
                </div>
            </div>
            <p class="project-approval-description" data-testid="approval-mode-description" class:full=move || scope.get() == "full">
                <strong>{move || t(locale.get(), match scope.get().as_str() {
                    "full" => "permissions.mode.full",
                    "auto" => "permissions.mode.auto",
                    _ => "permissions.mode.ask",
                })}</strong>
                <span>{move || t(locale.get(), match scope.get().as_str() {
                    "full" => "permissions.mode.full.desc",
                    "auto" => "permissions.mode.auto.desc",
                    _ => "permissions.mode.ask.desc",
                })}</span>
            </p>
            <details class="project-approval-advanced" data-testid="approval-mode-advanced">
                <summary>{move || t(locale.get(), "permissions.mode.advanced")}</summary>
                <div class="project-approval-row">
                    <p>{move || t(locale.get(), "permissions.mode.full.desc")}</p>
                    <div class="approval-seg">{button("full", "permissions.mode.full")}</div>
                </div>
            </details>
            {move || error.get().map(|message| view! { <p class="err" role="alert">{message}</p> })}
        </section>
    }
}

/// One skill/connector whitelist in the import preview. `None` (inherit) and
/// `Some([])` (allow none) read differently; missing entries are marked.
fn specialist_whitelist_view(
    locale: RwSignal<Locale>,
    entries: Option<Vec<String>>,
    missing: Vec<String>,
    test_id: &'static str,
) -> View {
    match entries {
        None => view! {
            <span class="hint" data-testid=test_id>{move || t(locale.get(), "specialists.inherit")}</span>
        }
        .into_view(),
        Some(list) if list.is_empty() => view! {
            <span class="hint" data-testid=test_id>{move || t(locale.get(), "specialists.import.none_allowed")}</span>
        }
        .into_view(),
        Some(list) => view! {
            <ul class="specialist-transfer-list" data-testid=test_id>
                {list.into_iter().map(|entry| {
                    let absent = missing.contains(&entry);
                    view! {
                        <li class:missing=absent>
                            <code>{entry}</code>
                            {absent.then(|| view! {
                                <small>{move || t(locale.get(), "specialists.import.missing")}</small>
                            })}
                        </li>
                    }
                }).collect_view()}
            </ul>
        }
        .into_view(),
    }
}

fn secret_kind_label(locale: Locale, kind: &str) -> String {
    t(
        locale,
        match kind {
            "private_key" => "specialists.secret.private_key",
            "token_prefix" => "specialists.secret.token_prefix",
            "bearer" => "specialists.secret.bearer",
            _ => "specialists.secret.assignment",
        },
    )
}

/// The Specialists import preview / export secret warning. The preview shows
/// the full instructions and needs an explicit "I reviewed this" before
/// Import enables. Escape is handled by the Settings capture listener.
fn specialist_transfer_dialog(
    locale: RwSignal<Locale>,
    transfer: RwSignal<Option<SpecialistTransfer>>,
    settings_busy: RwSignal<bool>,
    export_specialist: Callback<(String, bool)>,
    confirm_import: Callback<()>,
) -> impl IntoView {
    // Keyed on the preview itself so toggling the checkbox or the model does
    // not remount the dialog (and reset the instructions scroll position).
    let import_preview = create_memo(move |_| {
        transfer.with(|current| match current {
            Some(SpecialistTransfer::Import { preview, .. }) => Some(preview.clone()),
            _ => None,
        })
    });
    let secret_warning = create_memo(move |_| {
        transfer.with(|current| match current {
            Some(SpecialistTransfer::SecretWarning { id, name, findings }) => {
                Some((id.clone(), name.clone(), findings.clone()))
            }
            _ => None,
        })
    });
    let import_model_id = move || {
        transfer.with(|current| match current {
            Some(SpecialistTransfer::Import { model_id, .. }) => model_id.clone(),
            _ => String::new(),
        })
    };
    let import_reviewed = move || {
        transfer.with(|current| {
            matches!(
                current,
                Some(SpecialistTransfer::Import { reviewed: true, .. })
            )
        })
    };
    let import_error = move || {
        transfer.with(|current| match current {
            Some(SpecialistTransfer::Import { error, .. }) => error.clone(),
            _ => None,
        })
    };
    let close = move || {
        if !settings_busy.get_untracked() {
            transfer.set(None);
        }
    };
    view! {
        {move || import_preview.get().map(|preview| {
            let package = preview.package.clone();
            let conflict = preview.name_conflict.clone();
            let has_conflict = conflict.is_some();
            let matches = preview.model_matches.clone();
            let has_matches = !matches.is_empty();
            let hint = package.model_hint.clone();
            let any_missing = !preview.missing_skills.is_empty() || !preview.missing_connectors.is_empty();
            let unchecked_skills = !preview.skills_checked
                && package.skills.as_ref().is_some_and(|skills| !skills.is_empty());
            let source = format!("{} · {}", preview.file_name, format_bytes(preview.bytes));
            let instructions = package.instructions.clone();
            let instructions_empty = instructions.trim().is_empty();
            view! {
                <div class="overlay" on:click=move |_| close()>
                    <section class="modal specialist-transfer-dialog" role="dialog" aria-modal="true"
                        aria-labelledby="specialist-import-title" data-testid="specialist-import-preview"
                        on:click=|event| event.stop_propagation()>
                        <div class="ps-head">
                            <h2 id="specialist-import-title">{move || t(locale.get(), "specialists.import.title")}</h2>
                            <button type="button" class="ps-close"
                                title=move || t(locale.get(), "settings.cancel")
                                aria-label=move || t(locale.get(), "settings.cancel")
                                disabled=move || settings_busy.get()
                                on:click=move |_| close()>{compose_icon("close")}</button>
                        </div>
                        <p class="hint">{move || t(locale.get(), "specialists.import.safety")}</p>
                        {conflict.map(|conflict| view! {
                            <p class="err" role="alert" data-testid="specialist-import-conflict">
                                {move || tf(locale.get(), "specialists.import.conflict", &[("name", &conflict.name)])}
                            </p>
                        })}
                        <dl class="specialist-transfer-fields">
                            <dt>{move || t(locale.get(), "specialists.name")}</dt>
                            <dd data-testid="specialist-import-name">{package.name.clone()}</dd>
                            {(!package.description.trim().is_empty()).then(|| view! {
                                <dt>{move || t(locale.get(), "specialists.description")}</dt>
                                <dd>{package.description.clone()}</dd>
                            })}
                            <dt>{move || t(locale.get(), "specialists.import.source")}</dt>
                            <dd>{source}</dd>
                        </dl>
                        <div class="specialist-transfer-section">
                            <strong>{move || t(locale.get(), "specialists.instructions")}</strong>
                            <pre class="specialist-transfer-instructions" tabindex="0"
                                data-testid="specialist-import-instructions">{if instructions_empty {
                                    t(locale.get_untracked(), "specialists.import.no_instructions")
                                } else {
                                    instructions
                                }}</pre>
                        </div>
                        <div class="specialist-transfer-section">
                            <strong>{move || t(locale.get(), "specialists.skills")}</strong>
                            {specialist_whitelist_view(locale, package.skills.clone(), preview.missing_skills.clone(), "specialist-import-skills")}
                            {unchecked_skills.then(|| view! {
                                <span class="hint">{move || t(locale.get(), "specialists.import.skills_unchecked")}</span>
                            })}
                        </div>
                        <div class="specialist-transfer-section">
                            <strong>{move || t(locale.get(), "specialists.connectors")}</strong>
                            {specialist_whitelist_view(locale, package.connectors.clone(), preview.missing_connectors.clone(), "specialist-import-connectors")}
                        </div>
                        {any_missing.then(|| view! {
                            <p class="hint" data-testid="specialist-import-missing-hint">{move || t(locale.get(), "specialists.import.missing_hint")}</p>
                        })}
                        <div class="specialist-transfer-section">
                            <strong>{move || t(locale.get(), "specialists.model")}</strong>
                            {hint.map(|hint| view! {
                                <span class="hint" data-testid="specialist-import-model-hint">
                                    {move || tf(locale.get(), "specialists.import.model_hint", &[("provider", &hint.provider), ("model", &hint.model)])}
                                </span>
                            })}
                            {if has_matches {
                                view! {
                                    <select data-testid="specialist-import-model"
                                        aria-label=move || t(locale.get(), "specialists.model")
                                        on:change=move |ev| {
                                            let value = dom_value(&ev);
                                            transfer.update(|current| {
                                                if let Some(SpecialistTransfer::Import { model_id, .. }) = current {
                                                    *model_id = value;
                                                }
                                            });
                                        }>
                                        <option value="" prop:selected=move || import_model_id().is_empty()>
                                            {move || t(locale.get(), "specialists.model.follow")}
                                        </option>
                                        {matches.into_iter().map(|matched| {
                                            let value = matched.id.clone();
                                            let selected = matched.id.clone();
                                            let label = format!("{} · {}", matched.label, matched.provider);
                                            view! {
                                                <option value=value prop:selected=move || import_model_id() == selected>{label}</option>
                                            }
                                        }).collect_view()}
                                    </select>
                                }.into_view()
                            } else {
                                view! {
                                    <span class="hint" data-testid="specialist-import-model-follow">
                                        {move || t(locale.get(), "specialists.import.model_follow")}
                                    </span>
                                }.into_view()
                            }}
                        </div>
                        <label class="specialist-transfer-confirm">
                            <input type="checkbox" data-testid="specialist-import-reviewed"
                                prop:checked=import_reviewed
                                disabled=has_conflict
                                on:change=move |ev| {
                                    let checked = event_target_checked(&ev);
                                    transfer.update(|current| {
                                        if let Some(SpecialistTransfer::Import { reviewed, .. }) = current {
                                            *reviewed = checked;
                                        }
                                    });
                                } />
                            <span>{move || t(locale.get(), "specialists.import.reviewed")}</span>
                        </label>
                        {move || import_error().map(|message| view! {
                            <p class="err" role="alert" data-testid="specialist-import-error">{message}</p>
                        })}
                        <div class="row">
                            <button type="button" disabled=move || settings_busy.get() on:click=move |_| close()>
                                {move || t(locale.get(), "settings.cancel")}
                            </button>
                            <button type="button" class="primary" data-testid="specialist-import-confirm"
                                disabled=move || has_conflict || !import_reviewed() || settings_busy.get()
                                on:click=move |_| confirm_import.call(())>
                                {move || t(locale.get(), "specialists.import.confirm")}
                            </button>
                        </div>
                    </section>
                </div>
            }
        })}
        {move || secret_warning.get().map(|(id, name, findings)| view! {
            <div class="overlay" on:click=move |_| close()>
                <section class="modal specialist-transfer-dialog" role="alertdialog" aria-modal="true"
                    aria-labelledby="specialist-secret-title" data-testid="specialist-export-warning"
                    on:click=|event| event.stop_propagation()>
                    <div class="ps-head">
                        <h2 id="specialist-secret-title">{move || t(locale.get(), "specialists.export.secret_title")}</h2>
                        <button type="button" class="ps-close"
                            title=move || t(locale.get(), "settings.cancel")
                            aria-label=move || t(locale.get(), "settings.cancel")
                            disabled=move || settings_busy.get()
                            on:click=move |_| close()>{compose_icon("close")}</button>
                    </div>
                    <p class="hint">{move || tf(locale.get(), "specialists.export.secret_body", &[("name", &name)])}</p>
                    <ul class="specialist-transfer-list" data-testid="specialist-secret-findings">
                        {findings.into_iter().map(|finding| {
                            let line = finding.line.to_string();
                            let kind = finding.kind;
                            view! {
                                <li>
                                    <span>{move || {
                                        let loc = locale.get();
                                        let label = secret_kind_label(loc, &kind);
                                        tf(loc, "specialists.export.secret_line", &[("line", &line), ("kind", &label)])
                                    }}</span>
                                    <code>{finding.excerpt}</code>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                    <div class="row">
                        <button type="button" disabled=move || settings_busy.get() on:click=move |_| close()>
                            {move || t(locale.get(), "settings.cancel")}
                        </button>
                        <button type="button" class="primary" data-testid="specialist-export-anyway"
                            disabled=move || settings_busy.get()
                            on:click=move |_| export_specialist.call((id.clone(), true))>
                            {move || t(locale.get(), "specialists.export.anyway")}
                        </button>
                    </div>
                </section>
            </div>
        })}
    }
}

/// The confirmation or error from the last autosave, shown on the page whose
/// control made the change. Preferences have no Save button: each control
/// commits on change, so this line is the only feedback that it landed.
fn autosave_status(message: RwSignal<Option<(bool, String)>>) -> impl IntoView {
    move || {
        message.get().map(|(ok, text)| {
            view! {
                <div class="settings-status settings-autosave-status" data-testid="settings-autosave-status"
                    role="status" class:ok=ok class:fail=!ok>{text}</div>
            }
        })
    }
}

#[component]
pub(super) fn SettingsView(
    state: SettingsViewState,
    external_link_confirm: RwSignal<Option<String>>,
    open_project: Callback<String>,
    go_settings_section: Callback<String>,
    close_settings_subpage: Callback<()>,
    check_updates: Callback<web_sys::MouseEvent>,
    autosave_settings: Callback<()>,
    save_model_form: Callback<web_sys::MouseEvent>,
    save_specialist_form: Callback<web_sys::MouseEvent>,
    test_reviewer_form: Callback<web_sys::MouseEvent>,
    set_subagent_model: Callback<String>,
    validate_model_form: Callback<web_sys::MouseEvent>,
    fetch_endpoint_models: Callback<()>,
    start_specialist_chat: Callback<web_sys::MouseEvent>,
    refresh_conns: Callback<()>,
    refresh_skills: Callback<()>,
    reload_skills: Callback<()>,
    skills_reloading: RwSignal<bool>,
    refresh_approval_grants: Callback<()>,
    load_memory_file: Callback<String>,
    load_custom_conn_tools: Callback<ConnRow>,
    save_skill_tags: Callback<(String, String)>,
    set_visible_skills_enabled: Callback<bool>,
    install_skill_from: Callback<(String, String)>,
    install_plugin_from: Callback<(String, Option<String>)>,
    install_plugin_url: Callback<(String, String)>,
    set_plugin_enabled: Callback<(String, String, bool)>,
    use_plugin: Callback<(String, String, String, Vec<String>, bool)>,
    remove_plugin: Callback<(String, String)>,
    remove_specialist: Callback<String>,
    export_specialist: Callback<(String, bool)>,
    pick_specialist_import: Callback<()>,
    confirm_specialist_import: Callback<()>,
    open_add_host: Callback<()>,
    edit_ssh_host: Callback<String>,
    import_ssh_hosts: Callback<()>,
    import_wsl_contexts: Callback<()>,
    remove_ssh_host: Callback<String>,
    probe_compute_resource: Callback<String>,
    set_default_compute_resource: Callback<Option<String>>,
    open_terminal_session: Callback<TerminalSessionSummary>,
    save_auto_failure_analysis: Callback<AutoFailureAnalysisSettings>,
    sync_settings_changed: Callback<()>,
) -> impl IntoView {
    let expanded_connector_tools = create_rw_signal(HashSet::<(String, String)>::new());
    let SettingsViewState {
        locale,
        theme_mode,
        light_palette,
        dark_palette,
        ui_font_size,
        code_font_size,
        ui_font_family,
        code_font_family,
        selection_popup_enabled,
        send_with_modifier,
        custom_css,
        update_check_enabled,
        show_settings,
        settings_section,
        open_conn_key,
        channels_open,
        connectors,
        model_form,
        model_catalog_limits,
        conn_form,
        memory_selected,
        specialist_form,
        specialist_transfer,
        settings,
        bootstrap,
        settings_message,
        settings_busy,
        model_form_open,
        model_form_key,
        models,
        model_form_msg,
        show_acp_agents,
        acp_agents,
        active_acp_agent_id,
        acp_form,
        acp_form_msg,
        acp_infos,
        specialists,
        subagent_model,
        magpie_model,
        quick_actions,
        workflow_templates,
        workflow_studio,
        selected_workflow_template,
        specialist_form_open,
        memory_view,
        memory_editor,
        memory_msg,
        skills_list,
        skill_filter_tag,
        skills_search,
        skills_msg,
        plugins_list,
        plugins_msg,
        plugin_install_open,
        cred_status,
        cred_inputs,
        custom_credentials,
        cred_msg,
        approval_grants,
        conns_view,
        conn_form_open,
        conn_form_kind,
        conn_test_msg,
        custom_conn_tools,
        custom_conn_tools_loading,
        custom_conn_tool_errors,
        pet_status,
        ssh_hosts,
        execution_contexts,
        default_execution_context,
        runtime_interpreter_form,
        probing_context_id,
        delete_confirm,
        auto_failure_analysis,
    } = state;
    let acp_form_open = create_memo(move |_| acp_form.get().is_some());
    // Keep the edit/add branch stable while fields update. Reading the whole
    // form directly in the view gate remounts the inputs on every keystroke.
    let form_model_efforts = crate::app_support::use_model_efforts(move || {
        let form = model_form.get()?;
        if form.model.trim().is_empty() || form.is_image_model() {
            return None;
        }
        Some((
            form.provider,
            join_api_url(&form.api_url, &form.endpoint_suffix),
            form.model,
        ))
    });
    // Selectable efforts and where they come from: the exact catalog entry
    // (true), else the levels the endpoint's own model list reported (false).
    let form_efforts = create_memo(move |_| {
        if let Some(values) = form_model_efforts.get() {
            return Some((true, values));
        }
        model_form.with(|form| {
            form.as_ref()
                .filter(|form| !form.endpoint_efforts.is_empty())
                .map(|form| (false, form.endpoint_efforts.clone()))
        })
    });
    // DeepSeek on Chat Completions may always turn thinking off (#1773), even
    // when neither source above reports `none`.
    let form_thinking_off = create_memo(move |_| {
        model_form.with(|form| {
            form.as_ref().is_some_and(|form| {
                !form.is_image_model()
                    && crate::app_support::offers_thinking_off(
                        &form.provider,
                        &join_api_url(&form.api_url, &form.endpoint_suffix),
                        &form.model,
                    )
            })
        })
    });
    let field_invalid = move |field: &str| {
        model_form.with(|form| {
            form.as_ref()
                .is_some_and(|form| form.invalid_fields.iter().any(|known| known == field))
        })
    };
    let local_gateway = create_memo(move |_| {
        model_form.with(|form| {
            form.as_ref()
                .is_some_and(|form| crate::text::is_loopback_api_url(&form.api_url))
        })
    });
    // Only with suggestions: a `list` attribute turns the Model ID textbox
    // into a combobox for assistive technology.
    let has_model_suggestions = create_memo(move |_| {
        model_form.with(|form| {
            form.as_ref()
                .is_some_and(|form| !form.endpoint_models.is_empty())
        })
    });
    // "Fetch models" beside Model ID: `GET {base}/models`, offered as the
    // Model ID inputs' suggestions (one shared datalist).
    let fetch_models_button = move || {
        view! {
            <button type="button" class="model-fetch-btn" data-testid="model-fetch-models"
                title=move || t(locale.get(), "models.fetch_hint")
                class:busy=move || model_form.with(|f| f.as_ref().is_some_and(|f| f.endpoint_models_busy))
                aria-busy=move || model_form.with(|f| f.as_ref().is_some_and(|f| f.endpoint_models_busy)).to_string()
                disabled=move || settings_busy.get() || model_form.with(|f| f.as_ref().is_some_and(|f| f.endpoint_models_busy))
                on:click=move |_| fetch_endpoint_models.call(())>
                {compose_icon("refresh")}
                <span>{move || t(locale.get(), if model_form.with(|f| f.as_ref().is_some_and(|f| f.endpoint_models_busy)) { "models.fetching" } else { "models.fetch" })}</span>
            </button>
        }
    };
    let model_id_suggestions = move || {
        view! {
            <datalist id="model-id-suggestions">
                {move || model_form.with(|form| form.as_ref().map(|form| form.endpoint_models.iter().map(|entry| {
                    view! { <option value=entry.id.clone()></option> }
                }).collect_view()))}
            </datalist>
            {move || model_form.with(|form| form.as_ref().and_then(|form| form.endpoint_models_status.clone())).map(|(ok, text)| view! {
                <span class="hint span-2 model-fetch-status" class:fail=!ok data-testid="model-fetch-status" role="status">{text}</span>
            })}
        }
    };
    let model_form_is_edit =
        create_memo(move |_| model_form.get().is_some_and(|form| form.id.is_some()));
    // The chat/image/video fields must also keep their DOM nodes while values
    // change, otherwise token edits remount the focused input (#1243).
    let model_form_media_kind = create_memo(move |_| {
        let form = model_form.get();
        let image = form.as_ref().is_some_and(|f| f.is_image_model());
        let video = !image
            && form
                .as_ref()
                .is_some_and(|f| is_video_generation_model(&f.model));
        (image, video)
    });
    let memory_projects = create_rw_signal(Vec::<ProjectSummary>::new());
    let memory_project_menu_open = create_rw_signal(false);
    let global_memory_edit_id = create_rw_signal(None::<String>);
    let global_memory_editor = create_rw_signal(String::new());
    let global_memory_busy = create_rw_signal(false);
    let browser_filters = create_rw_signal(BrowserUrlFilters::default());
    let browser_filters_msg = create_rw_signal(None::<(bool, String)>);
    let browser_filters_busy = create_rw_signal(false);
    let browser_block_host = create_rw_signal(String::new());
    let browser_block_reason = create_rw_signal(String::new());
    let browser_prefer_host = create_rw_signal(String::new());
    let browser_prefer_reason = create_rw_signal(String::new());
    let browser_auto_launch = create_rw_signal(true);
    let browser_launch = create_rw_signal(BrowserLaunchSettings::default());
    let browser_auto_close_tabs = create_rw_signal(false);
    // The platform's sound catalog for the notification-sound picker (#1595).
    // It stays empty where the backend has no sounds, which hides the picker.
    let notification_sounds = create_rw_signal(Vec::<NotificationSound>::new());
    create_effect(move |_| {
        if show_settings.get()
            && settings_section.get() == "general"
            && notification_sounds.with_untracked(Vec::is_empty)
        {
            spawn_local(async move {
                if let Ok(value) =
                    invoke_checked("list_notification_sounds", JsValue::UNDEFINED).await
                {
                    if let Ok(sounds) =
                        serde_wasm_bindgen::from_value::<Vec<NotificationSound>>(value)
                    {
                        notification_sounds.set(sounds);
                    }
                }
            });
        }
    });
    // Plays the selected (possibly unsaved) sound, ignoring window focus and the switch.
    let preview_notification_sound = move |_| {
        let sound = settings.get_untracked().notification_sound;
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "sound": sound })).unwrap();
            if let Err(error) = invoke_checked("preview_notification_sound", arg).await {
                settings_message.set(Some((false, js_error_text(error))));
            }
        });
    };
    create_effect(move |_| {
        if show_settings.get() && settings_section.get() == "browser" {
            spawn_local(async move {
                if let Ok(value) =
                    invoke_checked("get_browser_url_filters", JsValue::UNDEFINED).await
                {
                    if let Ok(filters) = serde_wasm_bindgen::from_value::<BrowserUrlFilters>(value)
                    {
                        browser_filters.set(filters);
                    }
                }
                if let Ok(value) =
                    invoke_checked("get_browser_auto_launch", JsValue::UNDEFINED).await
                {
                    if let Ok(enabled) = serde_wasm_bindgen::from_value::<bool>(value) {
                        browser_auto_launch.set(enabled);
                    }
                }
                if let Ok(value) =
                    invoke_checked("get_browser_launch_target", JsValue::UNDEFINED).await
                {
                    if let Ok(current) =
                        serde_wasm_bindgen::from_value::<BrowserLaunchSettings>(value)
                    {
                        browser_launch.set(current);
                    }
                }
                if let Ok(value) =
                    invoke_checked("get_browser_auto_close_tabs", JsValue::UNDEFINED).await
                {
                    if let Ok(enabled) = serde_wasm_bindgen::from_value::<bool>(value) {
                        browser_auto_close_tabs.set(enabled);
                    }
                }
            });
        }
    });
    let save_browser_filters = Callback::new(move |next: BrowserUrlFilters| {
        browser_filters_busy.set(true);
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "filters": next })).unwrap();
            match invoke_checked("set_browser_url_filters", arg).await {
                Ok(value) => {
                    if let Ok(filters) = serde_wasm_bindgen::from_value::<BrowserUrlFilters>(value)
                    {
                        browser_filters.set(filters);
                        browser_filters_msg.set(Some((
                            true,
                            t(locale.get_untracked(), "browser.filters.saved").into(),
                        )));
                    }
                }
                Err(err) => browser_filters_msg.set(Some((false, js_error_text(err)))),
            }
            browser_filters_busy.set(false);
        });
    });
    let save_browser_auto_launch = Callback::new(move |enabled: bool| {
        browser_auto_launch.set(enabled);
        browser_filters_busy.set(true);
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "enabled": enabled })).unwrap();
            match invoke_checked("set_browser_auto_launch", arg).await {
                Ok(_) => browser_filters_msg.set(Some((
                    true,
                    t(locale.get_untracked(), "browser.auto_launch_saved").into(),
                ))),
                Err(err) => browser_filters_msg.set(Some((false, js_error_text(err)))),
            }
            browser_filters_busy.set(false);
        });
    });
    let save_browser_launch_target = Callback::new(move |target: String| {
        browser_filters_busy.set(true);
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "target": target })).unwrap();
            match invoke_checked("set_browser_launch_target", arg).await {
                Ok(value) => {
                    if let Ok(saved) =
                        serde_wasm_bindgen::from_value::<BrowserLaunchSettings>(value)
                    {
                        browser_launch.set(saved);
                    }
                    browser_filters_msg.set(Some((
                        true,
                        t(locale.get_untracked(), "browser.launch_target_saved").into(),
                    )));
                }
                Err(err) => {
                    // Draw the options again, so the list shows what is kept.
                    browser_launch.update(|_| {});
                    browser_filters_msg.set(Some((false, js_error_text(err))));
                }
            }
            browser_filters_busy.set(false);
        });
    });
    let pick_browser_program = move |_| {
        spawn_local(async move {
            match invoke_checked("pick_executable_file", JsValue::UNDEFINED).await {
                Ok(value) => {
                    if let Some(path) = value.as_string().filter(|path| !path.is_empty()) {
                        save_browser_launch_target.call(path);
                    }
                }
                Err(err) => browser_filters_msg.set(Some((false, js_error_text(err)))),
            }
        });
    };
    let save_browser_auto_close_tabs = Callback::new(move |enabled: bool| {
        browser_auto_close_tabs.set(enabled);
        browser_filters_busy.set(true);
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "enabled": enabled })).unwrap();
            match invoke_checked("set_browser_auto_close_tabs", arg).await {
                Ok(_) => browser_filters_msg.set(Some((
                    true,
                    t(locale.get_untracked(), "browser.auto_close_tabs_saved").into(),
                ))),
                Err(err) => browser_filters_msg.set(Some((false, js_error_text(err)))),
            }
            browser_filters_busy.set(false);
        });
    });
    create_effect(move |_| {
        if settings_section.get() != "memory" {
            memory_project_menu_open.set(false);
            global_memory_edit_id.set(None);
            global_memory_editor.set(String::new());
            return;
        }
        spawn_local(async move {
            let v = invoke("list_projects", JsValue::UNDEFINED).await;
            if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<ProjectSummary>>(v) {
                memory_projects.set(list);
            }
        });
    });
    let reset_memory_browse = move || {
        memory_selected.set(None);
        memory_editor.set(String::new());
        memory_msg.set(None);
        memory_project_menu_open.set(false);
    };
    let load_memory_project = Callback::new(move |id: String| {
        let current = memory_view
            .get_untracked()
            .map(|view| view.project_id)
            .unwrap_or_default();
        if id == current {
            memory_project_menu_open.set(false);
            return;
        }
        reset_memory_browse();
        spawn_local(async move {
            let arg = to_value(&serde_json::json!({ "projectId": id })).unwrap();
            match invoke_checked("get_memory_view", arg).await {
                Ok(v) => {
                    if let Ok(view) = serde_wasm_bindgen::from_value::<MemoryView>(v) {
                        memory_view.set(Some(view));
                    } else {
                        memory_msg.set(Some((
                            false,
                            t(locale.get_untracked(), "memory.load_failed").into(),
                        )));
                    }
                }
                Err(err) => {
                    memory_msg.set(Some((false, js_error_text(err))));
                }
            }
        });
    });
    let joining = create_rw_signal(false);
    let join_code = create_rw_signal(String::new());
    let join_busy = create_rw_signal(false);
    let join_error = create_rw_signal(None::<String>);
    let plugin_checksum = create_rw_signal(String::new());
    let plugin_source = create_rw_signal(String::new());
    let plugin_url = create_rw_signal(String::new());
    let plugin_install_mode = create_rw_signal("local".to_string());
    let plugin_search = create_rw_signal(String::new());
    let oauth_authorizing = create_rw_signal(false);
    let conn_testing = create_rw_signal(false);
    let conn_test_seq = create_rw_signal(0u64);
    let credential_page = create_rw_signal(None::<&'static str>);
    let credential_saving = create_rw_signal(false);
    let close_settings_subpage = Callback::new(move |()| {
        if credential_saving.get_untracked() {
            return;
        }
        if credential_page.get_untracked().is_some() {
            credential_page.set(None);
            cred_inputs.update(|inputs| {
                inputs.retain(|id, _| {
                    !CRED_GROUPS
                        .iter()
                        .any(|group| group.fields.iter().any(|field| field.id == id))
                })
            });
            cred_msg.set(None);
        } else {
            close_settings_subpage.call(());
        }
    });
    create_effect(move |_| {
        if !show_settings.get() || settings_section.get() != "credentials" {
            credential_page.set(None);
            cred_inputs.update(|inputs| {
                inputs.retain(|id, _| {
                    !CRED_GROUPS
                        .iter()
                        .any(|group| group.fields.iter().any(|field| field.id == id))
                })
            });
        }
    });
    let custom_cred_name = create_rw_signal(String::new());
    let custom_cred_env = create_rw_signal(String::new());
    let custom_cred_value = create_rw_signal(String::new());
    let custom_cred_busy = create_rw_signal(false);
    // Model-list drag-reorder state (local — no need to hoist to the app shell).
    let drag_model = create_rw_signal(None::<String>);
    let drop_model = create_rw_signal(None::<String>);
    // Agent-created SSH trust edges (`configure_ssh_trust`), shown under the
    // hosts they involve so the user can see and revoke them. Reloaded each
    // time the Environments section opens.
    let ssh_trust_edges = create_rw_signal(Vec::<SshTrustEdge>::new());
    let trust_cleanup_error = create_rw_signal(None::<String>);
    let quick_action_form = create_rw_signal(None::<QuickAction>);
    let quick_action_busy = create_rw_signal(false);
    let quick_action_error = create_rw_signal(None::<String>);
    // Skill details share the section breadcrumb and Escape navigation.
    let selected_skill = create_rw_signal(None::<String>);
    let skill_store_open = create_rw_signal(false);
    let skill_store_github = create_rw_signal(false);
    // Add skill installs globally unless the user picks this project.
    let skill_install_scope = create_rw_signal(String::from("global"));
    let skill_install_locations = create_rw_signal(None::<SkillInstallLocations>);
    let location_request = create_rw_signal(0_u64);
    let location_error = create_rw_signal(false);
    create_effect(move |_| {
        let generation = location_request.get_untracked().wrapping_add(1);
        location_request.set(generation);
        skill_install_locations.set(None);
        location_error.set(false);
        if !show_settings.get() || settings_section.get() != "skills" {
            return;
        }
        spawn_local(async move {
            let locations = invoke_checked("skill_install_locations", JsValue::UNDEFINED)
                .await
                .ok()
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<SkillInstallLocations>(value).ok()
                });
            if location_request.get_untracked() == generation {
                location_error.set(locations.is_none());
                skill_install_locations.set(locations);
            }
        });
    });
    create_effect(move |_| {
        if !show_settings.get() || settings_section.get() != "skills" {
            skill_store_open.set(false);
        }
    });
    create_effect(move |_| {
        if !show_settings.get()
            || settings_section.get() != "skills"
            || selected_skill
                .get()
                .is_some_and(|name| !skills_list.get().iter().any(|s| s.name == name))
        {
            selected_skill.set(None);
        }
    });
    let subscription_model_edit = create_memo(move |_| {
        model_form
            .get()
            .is_some_and(|form| is_subscription_provider(&form.provider))
    });
    let show_subscriptions = create_rw_signal(false);
    let show_decision = create_rw_signal(false);
    // Callers outside this view open the ACP tab by setting its signal alone.
    create_effect(move |_| {
        if show_acp_agents.get() {
            show_decision.set(false);
        }
    });
    let codex_login = create_rw_signal(None::<CodexLoginForm>);
    // Only mount/unmount the page when it opens/closes, not on every keystroke or poll.
    let codex_login_open = create_memo(move |_| codex_login.get().is_some());
    let codex_poll_gen = create_rw_signal(0u64);
    let close_settings_subpage = Callback::new(move |_| {
        selected_skill.set(None);
        if let Some(form) = codex_login.get_untracked() {
            if !form.login_id.is_empty() {
                let login_id = form.login_id;
                spawn_local(async move {
                    let arg = to_value(&serde_json::json!({ "loginId": login_id })).unwrap();
                    let _ = invoke_checked("cancel_codex_login", arg).await;
                });
            }
        }
        codex_poll_gen.update(|generation| *generation += 1);
        codex_login.set(None);
        close_settings_subpage.call(());
    });
    let open_codex_login = Callback::new(
        move |(provider, profile_id, model, label, account_only): (
            String,
            String,
            String,
            String,
            bool,
        )| {
            model_form.set(None);
            model_form_key.set(String::new());
            model_form_msg.set(None);
            acp_form.set(None);
            codex_poll_gen.update(|generation| *generation += 1);
            let mut form = blank_codex_login(&provider, &profile_id, &model, &label);
            form.account_only = account_only;
            codex_login.set(Some(form));
            let generation = codex_poll_gen.get_untracked();
            spawn_local(async move {
                let arg = to_value(&serde_json::json!({ "provider": provider })).unwrap();
                let Ok(value) = invoke_checked("codex_subscription_status", arg).await else {
                    return;
                };
                if codex_poll_gen.get_untracked() != generation {
                    return;
                }
                let Ok(status) = serde_wasm_bindgen::from_value::<serde_json::Value>(value) else {
                    return;
                };
                if status
                    .get("signed_in")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
                {
                    let account = status
                        .get("account_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    codex_login.update(|form| {
                        if let Some(form) = form {
                            form.saved_account = account;
                        }
                    });
                }
            });
        },
    );
    let go_settings_section = Callback::new(move |section: String| {
        close_settings_subpage.call(());
        go_settings_section.call(section);
    });
    create_effect(move |_| {
        if !show_settings.get() && codex_login.get_untracked().is_some() {
            close_settings_subpage.call(());
        }
    });
    let subscription_status =
        create_rw_signal(std::collections::HashMap::<String, Result<bool, String>>::new());
    let subscription_status_gen = create_rw_signal(0u64);
    let codex_accounts = create_rw_signal(Vec::<codex_login::CodexAccount>::new());
    let codex_usage = create_rw_signal(HashMap::<
        String,
        Result<codex_login::CodexAccountUsage, String>,
    >::new());
    let codex_account_msg = create_rw_signal(None::<(bool, String)>);
    let load_codex_usage = Callback::new(move |ids: Vec<String>| {
        let generation = subscription_status_gen.get_untracked();
        codex_usage.update(|usage| usage.retain(|id, _| !ids.contains(id)));
        ids.into_iter().for_each(|id| {
            spawn_local(async move {
                let arg = to_value(&serde_json::json!({ "accountId": id })).unwrap();
                let report = invoke_checked("codex_account_usage", arg)
                    .await
                    .map_err(js_error_text)
                    .and_then(|value| {
                        serde_wasm_bindgen::from_value::<codex_login::CodexAccountUsage>(value)
                            .map_err(|error| error.to_string())
                    });
                if subscription_status_gen.get_untracked() == generation {
                    codex_usage.update(|usage| {
                        usage.insert(id, report);
                    });
                }
            });
        });
    });
    let import_codex_local = move |_| {
        if settings_busy.get_untracked() {
            return;
        }
        settings_busy.set(true);
        codex_account_msg.set(None);
        spawn_local(async move {
            match invoke_checked("import_local_codex_accounts", JsValue::UNDEFINED)
                .await
                .map_err(js_error_text)
                .and_then(|value| {
                    serde_wasm_bindgen::from_value::<codex_login::CodexImportResult>(value)
                        .map_err(|error| error.to_string())
                }) {
                Ok(result) => {
                    let ids = result
                        .accounts
                        .iter()
                        .map(|account| account.account_id.clone())
                        .collect();
                    codex_accounts.set(result.accounts);
                    subscription_status.update(|statuses| {
                        statuses.insert("codex".into(), Ok(true));
                    });
                    codex_account_msg.set(Some((
                        true,
                        tf(
                            locale.get_untracked(),
                            "subscriptions.imported",
                            &[("n", &result.imported.to_string())],
                        ),
                    )));
                    load_codex_usage.call(ids);
                }
                Err(error) => codex_account_msg.set(Some((false, error))),
            }
            settings_busy.set(false);
        });
    };
    create_effect(move |_| {
        let visible = show_settings.get()
            && settings_section.get() == "models"
            && show_subscriptions.get()
            && !codex_login_open.get();
        subscription_status_gen.update(|generation| *generation += 1);
        if visible {
            let generation = subscription_status_gen.get_untracked();
            subscription_status.set(Default::default());
            codex_account_msg.set(None);
            spawn_local(async move {
                let Ok(Ok(list)) = invoke_checked("list_codex_accounts", JsValue::UNDEFINED)
                    .await
                    .map(serde_wasm_bindgen::from_value::<Vec<codex_login::CodexAccount>>)
                else {
                    return;
                };
                if subscription_status_gen.get_untracked() != generation {
                    return;
                }
                let ids = list
                    .iter()
                    .map(|account| account.account_id.clone())
                    .collect();
                codex_accounts.set(list);
                load_codex_usage.call(ids);
            });
            for provider in ["chatgpt", "codex", "xai"] {
                spawn_local(async move {
                    let status = invoke_checked(
                        "codex_subscription_status",
                        to_value(&serde_json::json!({"provider": provider})).unwrap(),
                    )
                    .await
                    .map_err(js_error_text)
                    .and_then(|value| {
                        serde_wasm_bindgen::from_value::<
                            crate::dto::codex_login::CodexSubscriptionStatus,
                        >(value)
                        .map(|status| status.signed_in)
                        .map_err(|error| error.to_string())
                    });
                    if subscription_status_gen.get_untracked() == generation {
                        subscription_status.update(|statuses| {
                            statuses.insert(provider.into(), status);
                        });
                    }
                });
            }
        }
    });
    // Specialist skill whitelist picker: search query + filtered results, so a
    // large skill library never renders as an unbounded checkbox list.
    let specialist_skill_query = create_rw_signal(String::new());
    // Saved custom specialist open in the form, if any: only those export.
    let specialist_export_id = create_memo(move |_| {
        specialist_form.with(|form| {
            form.as_ref()
                .filter(|form| !form.id.is_empty() && !form.builtin)
                .map(|form| form.id.clone())
        })
    });
    let specialist_filtered_skills = create_memo(move |_| {
        let query = specialist_skill_query.get();
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        skills_list
            .get()
            .into_iter()
            .filter(|s| {
                s.name.to_lowercase().contains(&query)
                    || s.description.to_lowercase().contains(&query)
                    || s.scope.to_lowercase().contains(&query)
                    || s.tags.iter().any(|tag| tag.to_lowercase().contains(&query))
            })
            .collect::<Vec<_>>()
    });
    window_capture_escape(move || {
        if !show_settings.get_untracked() {
            return false;
        }
        if delete_confirm.get_untracked().is_some()
            || external_link_confirm.get_untracked().is_some()
        {
            return false;
        }
        // The specialist import preview / export warning sits above the
        // Specialists page and its form. Keep it open while a save dialog or
        // import is in flight, but never let Escape fall through to the page.
        if specialist_transfer.get_untracked().is_some() {
            if !settings_busy.get_untracked() {
                specialist_transfer.set(None);
            }
            return true;
        }
        if joining.get_untracked() {
            joining.set(false);
            return true;
        }
        if memory_project_menu_open.get_untracked() {
            memory_project_menu_open.set(false);
            return true;
        }
        if let Some(document) = web_sys::window().and_then(|window| window.document()) {
            if let Ok(Some(details)) = document.query_selector("details.settings-add-menu[open]") {
                let _ = details.remove_attribute("open");
                return true;
            }
        }
        if quick_action_form.get_untracked().is_some() {
            quick_action_form.set(None);
            return true;
        }
        // Breadcrumb subpages (memory file, model/ACP/specialist/conn/channel
        // editors): one Escape returns to the section list, not the app.
        let has_subpage = credential_page.get_untracked().is_some()
            || selected_skill.get_untracked().is_some()
            || memory_selected.get_untracked().is_some()
            || model_form.get_untracked().is_some()
            || acp_form.get_untracked().is_some()
            || specialist_form.get_untracked().is_some()
            || conn_form.get_untracked().is_some()
            || open_conn_key.get_untracked().is_some()
            || channels_open.get_untracked().is_some()
            || codex_login.get_untracked().is_some();
        if has_subpage {
            close_settings_subpage.call(());
            return true;
        }
        // Workflow Studio is a full-page settings surface; its own Escape
        // stack (connect → portfolio → back) is registered later and wins.
        false
    });
    create_effect(move |_| {
        if show_settings.get() && settings_section.get() == "environments" {
            spawn_local(async move {
                if let Ok(value) = invoke_checked("list_ssh_trust_edges", JsValue::UNDEFINED).await
                {
                    if let Ok(edges) = serde_wasm_bindgen::from_value::<Vec<SshTrustEdge>>(value) {
                        ssh_trust_edges.set(edges);
                    }
                }
            });
        }
    });
    // Storage / Usage panes fetch on every open; stale data stays visible
    // while the refresh (a blocking directory scan for storage) runs.
    let storage_usage = create_rw_signal(None::<StorageUsage>);
    let storage_project = create_rw_signal(String::new());
    let token_usage = create_rw_signal(None::<TokenUsageOverview>);
    let selected_usage_workspace = create_rw_signal(None::<ProjectTokenUsage>);
    let session_token_usage = create_rw_signal(None::<SessionTokenUsagePage>);
    let usage_session_page = create_rw_signal(0usize);
    let usage_activity_mode = create_rw_signal(UsageActivityMode::Daily);
    create_effect(move |_| {
        if show_settings.get() && settings_section.get() == "storage" {
            spawn_local(async move {
                if let Ok(value) = invoke_checked("get_storage_usage", JsValue::UNDEFINED).await {
                    if let Ok(usage) = serde_wasm_bindgen::from_value::<StorageUsage>(value) {
                        let selected = storage_project.get_untracked();
                        if !selected.is_empty()
                            && !usage.projects.iter().any(|project| project.id == selected)
                        {
                            storage_project.set(String::new());
                        }
                        storage_usage.set(Some(usage));
                    }
                }
            });
        }
    });
    create_effect(move |_| {
        if show_settings.get() && settings_section.get() == "usage" {
            spawn_local(async move {
                if let Ok(value) = invoke_checked("get_token_usage", JsValue::UNDEFINED).await {
                    if let Ok(overview) =
                        serde_wasm_bindgen::from_value::<TokenUsageOverview>(value)
                    {
                        token_usage.set(Some(overview));
                    }
                }
            });
        }
    });
    create_effect(move |_| {
        if !show_settings.get() || settings_section.get() != "usage" {
            return;
        }
        let Some(workspace) = selected_usage_workspace.get() else {
            return;
        };
        let page = usage_session_page.get();
        let project_id = workspace.project_id;
        session_token_usage.set(None);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({
                "projectId": project_id,
                "offset": page.saturating_mul(USAGE_SESSION_PAGE_SIZE),
                "limit": USAGE_SESSION_PAGE_SIZE,
            }))
            .unwrap();
            let Ok(value) = invoke_checked("get_session_token_usage", args).await else {
                return;
            };
            let Ok(result) = serde_wasm_bindgen::from_value::<SessionTokenUsagePage>(value) else {
                return;
            };
            if selected_usage_workspace
                .get_untracked()
                .as_ref()
                .is_none_or(|workspace| workspace.project_id != project_id)
                || usage_session_page.get_untracked() != page
            {
                return;
            }
            let page_count = (result.total.max(0) as usize).div_ceil(USAGE_SESSION_PAGE_SIZE);
            if page > 0 && page >= page_count {
                usage_session_page.set(page_count.saturating_sub(1));
            } else {
                session_token_usage.set(Some(result));
            }
        });
    });
    create_effect(move |_| {
        if joining.get() {
            focus_element_soon("sync-device-code");
        }
    });
    let choose_sync_folder = move |_| {
        spawn_local(async move {
            let value = invoke("pick_directory", JsValue::UNDEFINED).await;
            if let Ok(path) = serde_wasm_bindgen::from_value::<String>(value) {
                settings.update(|current| current.sync_folder = path);
                autosave_settings.call(());
            }
        });
    };
    let choose_pet_directory = move |_| {
        spawn_local(async move {
            let value = invoke("pick_directory", JsValue::UNDEFINED).await;
            if let Ok(path) = serde_wasm_bindgen::from_value::<String>(value) {
                settings.update(|current| current.pet_directory = path);
                autosave_settings.call(());
            }
        });
    };
    let open_sync_guide = move |_| {
        let page = if locale.get_untracked() == Locale::Zh {
            "project-sync.zh-CN.md"
        } else {
            "project-sync.md"
        };
        crate::bindings::open_external_url(format!(
            "https://github.com/xuzhougeng/wisp-science/blob/main/docs/{page}"
        ));
    };
    let join_project = move |_| {
        let code = join_code.get();
        if code.trim().is_empty() || join_busy.get_untracked() {
            return;
        }
        join_busy.set(true);
        join_error.set(None);
        spawn_local(async move {
            let args = to_value(&serde_json::json!({ "code": code })).unwrap();
            match invoke_checked("join_synced_project", args).await {
                Ok(value) => {
                    if let Ok(Some(project)) =
                        serde_wasm_bindgen::from_value::<Option<ProjectSummary>>(value)
                    {
                        joining.set(false);
                        join_code.set(String::new());
                        show_settings.set(false);
                        open_project.call(project.id);
                    }
                }
                Err(error) => {
                    let message = localize_backend(locale.get_untracked(), &js_error_text(error));
                    join_error.set(Some(message));
                }
            }
            join_busy.set(false);
        });
    };
    let persist_quick_action = Callback::new(move |action: QuickAction| {
        if quick_action_busy.get_untracked() {
            return;
        }
        quick_action_busy.set(true);
        quick_action_error.set(None);
        spawn_local(async move {
            let args = serde_json::json!({ "action": action });
            match invoke_checked("save_quick_action", to_value(&args).unwrap()).await {
                Ok(value) => match serde_wasm_bindgen::from_value::<Vec<QuickAction>>(value) {
                    Ok(items) => {
                        quick_actions.set(items);
                        quick_action_form.set(None);
                    }
                    Err(error) => quick_action_error.set(Some(error.to_string())),
                },
                Err(error) => quick_action_error.set(Some(js_error_text(error))),
            }
            quick_action_busy.set(false);
        });
    });
    let save_quick_action_form = Callback::new(move |_: web_sys::MouseEvent| {
        let Some(action) = quick_action_form.get_untracked() else {
            return;
        };
        persist_quick_action.call(action);
    });
    let remove_quick_action = Callback::new(move |action_id: String| {
        if quick_action_busy.get_untracked() {
            return;
        }
        quick_action_busy.set(true);
        quick_action_error.set(None);
        spawn_local(async move {
            let args = serde_json::json!({ "actionId": action_id });
            match invoke_checked("remove_quick_action", to_value(&args).unwrap()).await {
                Ok(value) => match serde_wasm_bindgen::from_value::<Vec<QuickAction>>(value) {
                    Ok(items) => quick_actions.set(items),
                    Err(error) => quick_action_error.set(Some(error.to_string())),
                },
                Err(error) => quick_action_error.set(Some(js_error_text(error))),
            }
            quick_action_busy.set(false);
        });
    });

    // Settings → Environments (运行环境) lists this computer's contexts
    // (local, WSL) and, in its own block, the SSH ones with their trust edges.
    let context_list = move |servers: bool| {
        view! {
                        <div class="settings-list environment-settings-list">
                            {move || {
                                let contexts = execution_contexts.get().into_iter()
                                    .filter(|context| (context.kind == "ssh") == servers)
                                    .collect::<Vec<_>>();
                                let hosts = ssh_hosts.get();
                                let trust_edges = ssh_trust_edges.get();
                                if contexts.is_empty() {
                                    return view! { <div class="settings-list-empty">{t(locale.get(), if servers { "servers.empty" } else { "environments.empty" })}</div> }.into_view();
                                }
                                contexts.into_iter().map(|context| {
                                    // An edge involves two hosts; list it under both so it
                                    // stays visible even after one endpoint is deleted.
                                    let context_trust_edges = trust_edges.iter()
                                        .filter(|edge| edge.source_context_id == context.id
                                            || edge.destination_context_id == context.id)
                                        .cloned()
                                        .collect::<Vec<_>>();
                                    let context_id = context.id.clone();
                                    let title = if context.kind == "local" {
                                        t(locale.get(), "compute.local").to_string()
                                    } else if context.label.trim().is_empty() {
                                        context.id.clone()
                                    } else {
                                        context.label.clone()
                                    };
                                    let connection = context.id.strip_prefix("ssh:")
                                        .and_then(|alias| hosts.iter().find(|host| host.alias == alias))
                                        .map(|host| match (&host.user, host.port) {
                                            (Some(user), Some(port)) => format!("{user}@{}:{port}", host.alias),
                                            (Some(user), None) => format!("{user}@{}", host.alias),
                                            (None, Some(port)) => format!("{}:{port}", host.alias),
                                            (None, None) => host.alias.clone(),
                                        })
                                        .unwrap_or_else(|| context.id.clone());
                                    let capability_summary = format!(" · {}", context_capability_summary(&context));
                                    let config_context = context.clone();
                                    let probe_id = context_id.clone();
                                    let probe_busy_id = context_id.clone();
                                    let probe_label_id = context_id.clone();
                                    let probe_status_id = context_id.clone();
                                    let is_ssh = context.kind == "ssh";
                                    let ssh_alias = context.id.strip_prefix("ssh:").map(str::to_string);
                                    let edit_alias = ssh_alias.clone();
                                    let remove_alias = ssh_alias;
                                    view! {
                                        <div class="settings-list-row environment-settings-row" data-context-id=context_id>
                                            <span class="environment-server-icon">
                                                {compose_icon("server")}
                                            </span>
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">{title}</span>
                                                <span class="settings-list-sub">
                                                    {connection}
                                                    {capability_summary}
                                                </span>
                                                {move || (probing_context_id.get().as_deref() == Some(probe_status_id.as_str())).then(|| view! {
                                                    <span class="environment-probe-feedback" role="status">
                                                        <span class="environment-probe-spinner" aria-hidden="true"></span>
                                                        {if is_ssh {
                                                            t(locale.get(), "contexts.probing_ssh")
                                                        } else {
                                                            t(locale.get(), "contexts.probing_local")
                                                        }}
                                                    </span>
                                                })}
                                            </div>
                                            <div class="settings-list-actions">
                                                {edit_alias.map(|alias| view! {
                                                    <button type="button" class="environment-edit"
                                                        title=move || t(locale.get(), "environments.edit")
                                                        aria-label=move || t(locale.get(), "environments.edit")
                                                        on:click=move |_| edit_ssh_host.call(alias.clone())>
                                                        {t(locale.get(), "environments.edit")}
                                                    </button>
                                                })}
                                                <button type="button" class="environment-runtime-config"
                                                    title=move || t(locale.get(), "contexts.configure_interpreters")
                                                    aria-label=move || t(locale.get(), "contexts.configure_interpreters")
                                                    on:click=move |_| runtime_interpreter_form.set(Some(
                                                        RuntimeInterpreterForm::from_context(&config_context)
                                                    ))>
                                                    {t(locale.get(), "runtime.configure")}
                                                </button>
                                                <button type="button" class="environment-probe"
                                                    disabled=move || probing_context_id.get().is_some()
                                                    aria-busy=move || if probing_context_id.get().as_deref() == Some(probe_busy_id.as_str()) { "true" } else { "false" }
                                                    on:click=move |_| probe_compute_resource.call(probe_id.clone())>
                                                    {move || if probing_context_id.get().as_deref() == Some(probe_label_id.as_str()) {
                                                        t(locale.get(), "contexts.probing")
                                                    } else {
                                                        t(locale.get(), "contexts.probe")
                                                    }}
                                                </button>
                                                <span class="environment-remove-slot">
                                                    {remove_alias.map(|alias| view! {
                                                        <button type="button" class="settings-list-remove"
                                                            title=move || t(locale.get(), "environments.remove")
                                                            aria-label=move || t(locale.get(), "environments.remove")
                                                            on:click=move |_| {
                                                                let alias = alias.clone();
                                                                spawn_local(async move {
                                                                    let args = to_value(&serde_json::json!({
                                                                        "contextId": format!("ssh:{alias}"),
                                                                    }))
                                                                    .unwrap();
                                                                    let report = invoke_checked("context_disposal_report", args)
                                                                        .await
                                                                        .ok()
                                                                        .and_then(|value| serde_wasm_bindgen::from_value::<ContextDisposalReport>(value).ok());
                                                                    match report {
                                                                        Some(report)
                                                                            if report.external_references > 0
                                                                                || report.staged_files > 0
                                                                                || report.active_runs > 0 =>
                                                                        {
                                                                            let detail = tf(
                                                                                locale.get_untracked(),
                                                                                "hosts.disposal_detail",
                                                                                &[
                                                                                    ("refs", &report.external_references.to_string()),
                                                                                    ("files", &report.staged_files.to_string()),
                                                                                    ("runs", &report.active_runs.to_string()),
                                                                                ],
                                                                            );
                                                                            delete_confirm.set(Some(DeleteConfirm::Host {
                                                                                alias: alias.clone(),
                                                                                label: alias.clone(),
                                                                                detail,
                                                                            }));
                                                                        }
                                                                        _ => remove_ssh_host.call(alias.clone()),
                                                                    }
                                                                });
                                                            }>
                                                            {compose_icon("close")}
                                                        </button>
                                                    })}
                                                </span>
                                            </div>
                                        </div>
                                        {(!context_trust_edges.is_empty()).then(|| view! {
                                            <div class="environment-trust-edges">
                                                {context_trust_edges.into_iter().map(|edge| {
                                                    let title = format!("{} → {}",
                                                        trust_alias(&edge.source_context_id),
                                                        trust_alias(&edge.destination_context_id));
                                                    let target = match edge.destination_port {
                                                        Some(port) => format!("{}:{port}", edge.destination_target),
                                                        None => edge.destination_target.clone(),
                                                    };
                                                    let date = js_sys::Date::new(&JsValue::from_f64(edge.verified_at as f64 * 1000.0))
                                                        .to_locale_date_string(
                                                            if locale.get() == Locale::Zh { "zh-CN" } else { "en-US" },
                                                            &JsValue::UNDEFINED,
                                                        )
                                                        .as_string()
                                                        .unwrap_or_default();
                                                    let kind_key = if edge.managed {
                                                        "environments.trust_managed"
                                                    } else {
                                                        "environments.trust_verified"
                                                    };
                                                    let sub = format!("{} · {target} · {date}", t(locale.get(), kind_key));
                                                    let source = edge.source_context_id.clone();
                                                    let destination = edge.destination_context_id.clone();
                                                    view! {
                                                        <div class="environment-trust-edge">
                                                            <span class="environment-trust-edge-title">{title}</span>
                                                            <span class="environment-trust-edge-sub">{sub}</span>
                                                            <button type="button" class="environment-trust-revoke"
                                                                title=move || t(locale.get(), "environments.trust_revoke")
                                                                aria-label=move || t(locale.get(), "environments.trust_revoke")
                                                                on:click=move |_| {
                                                                    let source = source.clone();
                                                                    let destination = destination.clone();
                                                                    spawn_local(async move {
                                                                        let args = to_value(&serde_json::json!({
                                                                            "sourceContextId": source,
                                                                            "destinationContextId": destination,
                                                                        })).unwrap();
                                                                        match invoke_checked("revoke_ssh_trust_edge", args).await {
                                                                            Ok(value) => {
                                                                                if let Ok(response) = serde_wasm_bindgen::from_value::<RevokeTrustResponse>(value) {
                                                                                    ssh_trust_edges.set(response.edges);
                                                                                    trust_cleanup_error.set(response.cleanup_error);
                                                                                }
                                                                            }
                                                                            Err(error) => trust_cleanup_error.set(Some(
                                                                                localize_backend(locale.get_untracked(), &js_error_text(error)),
                                                                            )),
                                                                        }
                                                                    });
                                                                }>
                                                                {move || t(locale.get(), "environments.trust_revoke")}
                                                            </button>
                                                        </div>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        })}
                                    }.into_view()
                                }).collect_view()
                            }}
                        </div>
        }
    };
    move || {
        show_settings.get().then(|| view! {
        <div class="settings-page"
            class:workflow-studio-mode=move || settings_section.get() == "workflows"
            class:model-list-mode=move || settings_section.get() == "models" && model_form.get().is_none() && acp_form.get().is_none() && codex_login.get().is_none()>
            <SettingsNavigation locale settings_section go_settings_section show_settings />
            <div class="settings-content">
                {move || {
                    let sec = settings_section.get();
                    let loc = locale.get();
                    let parent = settings_section_label(loc, &sec);
                    let open_conn_name = open_conn_key.get().and_then(|k| {
                        connectors.get().and_then(|v| {
                            v.connectors.into_iter().find(|c| c.key == k).map(|c| c.name)
                        })
                    });
                    let sub = settings_subpage_label(
                        loc,
                        &sec,
                        model_form.get().as_ref(),
                        conn_form.get().as_ref(),
                        open_conn_name.as_deref(),
                        memory_selected.get().as_deref(),
                        specialist_form.get().as_ref(),
                        acp_form.get().as_ref(),
                        channels_open.get().as_deref(),
                    ).or_else(|| {
                        (sec == "credentials").then(|| credential_page.get()).flatten()
                            .and_then(|id| CRED_GROUPS.iter().find(|group| group.id == id))
                            .map(|group| t(loc, group.name_key).to_string())
                    }).or_else(|| selected_skill.get())
                    .or_else(|| codex_login.get().map(|form| t(loc, login_key(&form.provider, "codex.login.title"))));
                    view! {
                        <div class="settings-head">
                            <div class="settings-head-main">
                                {sub.is_some().then(|| view! {
                                    <button type="button" class="settings-head-back"
                                        title=move || t(locale.get(), "settings.back")
                                        on:click=move |_| close_settings_subpage.call(())>{compose_icon("chevron-left")}</button>
                                })}
                                {move || if let Some(child) = sub.clone() {
                                    view! {
                                        <div class="settings-breadcrumb">
                                            <button type="button" class="settings-crumb-link"
                                                on:click=move |_| close_settings_subpage.call(())>{parent.clone()}</button>
                                            <span class="settings-crumb-sep">{crate::app_support::compose_icon("chevron-right")}</span>
                                            <span class="settings-crumb-current">{child}</span>
                                        </div>
                                    }.into_view()
                                } else {
                                    view! { <h2>{parent.clone()}</h2> }.into_view()
                                }}
                            </div>
                        </div>
                    }
                }}
                {move || (settings_section.get() == "general").then(|| view! {
                    <div class="settings-pane general-settings-pane" data-testid="general-settings-pane">
                        <section class="general-preferences" data-testid="general-preferences">
                        <div class="general-preference-groups">
                        <section class="general-group general-language-group">
                        <div class="general-fields">
                        <label class="general-field general-field-inline"><span>{move || t(locale.get(), "settings.language")}</span>
                            <select data-testid="settings-language"
                                on:change=move|ev| {
                                    let code = dom_value(&ev);
                                    let loc = Locale::from_code(&code);
                                    locale.set(loc);
                                    set_document_lang(loc);
                                    settings.update(|s| s.locale = code);
                                    autosave_settings.call(());
                                }
                                // Bind `selected` on the options instead of `value` on the
                                // select: the select's `value` property is applied before the
                                // option children exist, so it falls back to the first option
                                // and shows "English" while the locale is Chinese (#431).
                                >
                                <option value="en" prop:selected=move || locale.get() == Locale::En>{move || t(locale.get(), "settings.language.en")}</option>
                                <option value="zh" prop:selected=move || locale.get() == Locale::Zh>{move || t(locale.get(), "settings.language.zh")}</option>
                            </select>
                        </label>
                        </div>
                        </section>
                        <section class="general-group" aria-labelledby="general-notifications-heading">
                        <h3 id="general-notifications-heading">{move || t(locale.get(), "settings.general.notifications")}</h3>
                        <div class="general-fields">
                        <div class="appearance-config-row">
                            <div>
                                <strong id="general-notifications-label">{move || t(locale.get(), "settings.notifications")}</strong>
                                <span>{move || t(locale.get(), "settings.notifications_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="notifications-enabled" aria-labelledby="general-notifications-label"
                                    prop:checked=move || settings.get().notifications_enabled
                                    on:change=move |ev| {
                                        settings.update(|current| current.notifications_enabled = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <div class="appearance-config-row notification-sound-row">
                            <div>
                                <strong id="general-notification-sound-label">{move || t(locale.get(), "settings.notification_sound")}</strong>
                                <span>{move || t(locale.get(), "settings.notification_sound_hint")}</span>
                                {move || {
                                    let sounds = notification_sounds.get();
                                    (!sounds.is_empty()).then(|| view! {
                                        <div class="notification-sound-picker">
                                            // Bind `selected` on the options, not `value` on the select (#431).
                                            <select data-testid="notification-sound"
                                                aria-label=move || t(locale.get(), "settings.notification_sound_choice")
                                                on:change=move |ev| {
                                                    settings.update(|current| current.notification_sound = dom_value(&ev));
                                                    autosave_settings.call(());
                                                }>
                                                {sounds.into_iter().map(|sound| {
                                                    let value = sound.id.clone();
                                                    let id = sound.id.clone();
                                                    view! {
                                                        <option value=value prop:selected=move || settings.get().notification_sound == id>
                                                            {move || notification_sound_label(locale.get(), &sound)}
                                                        </option>
                                                    }
                                                }).collect_view()}
                                            </select>
                                            <button type="button" class="btn-ghost" data-testid="notification-sound-preview"
                                                on:click=preview_notification_sound>{move || t(locale.get(), "settings.notification_sound_preview")}</button>
                                        </div>
                                    })
                                }}
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="notification-sound-enabled" aria-labelledby="general-notification-sound-label"
                                    prop:checked=move || settings.get().notification_sound_enabled
                                    on:change=move |ev| {
                                        settings.update(|current| current.notification_sound_enabled = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <div class="appearance-config-row">
                            <div>
                                <strong id="general-update-check-label">{move || t(locale.get(), "settings.update_check")}</strong>
                                <span>{move || t(locale.get(), "settings.update_check_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="update-check-enabled" aria-labelledby="general-update-check-label"
                                    prop:checked=move || update_check_enabled.get()
                                    on:change=move |ev| {
                                        let on = event_target_checked(&ev);
                                        update_check_enabled.set(on);
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({ "enabled": on })).unwrap();
                                            let _ = invoke("set_update_check_enabled", arg).await;
                                        });
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        </div>
                        <div class="row general-update-actions">
                                <span class="settings-version">{concat!("Wisp Science v", env!("CARGO_PKG_VERSION"))}</span>
                                <button type="button" disabled=move || settings_busy.get() on:click=move |ev| check_updates.call(ev)>{move || t(locale.get(), "settings.check_updates")}</button>
                        </div>
                        </section>
                        </div>
                        {autosave_status(settings_message)}
                        </section>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "network").then(|| view! {
                    <div class="settings-pane network-settings-pane" data-testid="network-settings-pane">
                        <crate::network_settings::NetworkSettingsView settings=settings />
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "session").then(|| view! {
                    <div class="settings-pane session-settings-pane" data-testid="session-settings-pane">
                        <section class="settings-card session-preferences">
                        <h3>{move || t(locale.get(), "settings.session.input")}</h3>
                        <div class="session-fields">
                        <label class="appearance-config-row session-shortcut-row">
                            <div>
                                <strong>{move || t(locale.get(), "settings.send_shortcut")}</strong>
                            </div>
                            <select data-testid="send-shortcut" class="session-inline-select"
                                prop:value=move || if send_with_modifier.get() { "modifier_enter" } else { "enter" }
                                on:change=move |ev| send_with_modifier.set(dom_value(&ev) == "modifier_enter")>
                                <option value="enter" prop:selected=move || !send_with_modifier.get()>{move || t(locale.get(), "settings.send_shortcut.enter")}</option>
                                <option value="modifier_enter" prop:selected=move || send_with_modifier.get()>{move || tf(
                                    locale.get(),
                                    "settings.send_shortcut.modifier_enter",
                                    &[("modifier", if is_mac() { "Cmd" } else { "Ctrl" })],
                                )}</option>
                            </select>
                        </label>
                        <div class="appearance-config-row">
                            <div>
                                <strong id="session-selection-popup-label">{move || t(locale.get(), "settings.selection_popup")}</strong>
                                <span>{move || t(locale.get(), "settings.selection_popup_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="selection-popup-enabled" aria-labelledby="session-selection-popup-label"
                                    prop:checked=move || selection_popup_enabled.get()
                                    on:change=move |ev| selection_popup_enabled.set(event_target_checked(&ev)) />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <div class="appearance-config-row">
                            <div>
                                <strong id="session-resume-last-session-label">{move || t(locale.get(), "settings.resume_last_session")}</strong>
                                <span>{move || t(locale.get(), "settings.resume_last_session_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="resume-last-session-enabled" aria-labelledby="session-resume-last-session-label"
                                    prop:checked=move || settings.get().resume_last_session
                                    on:change=move |ev| {
                                        settings.update(|current| current.resume_last_session = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        </div>
                        <h3>{move || t(locale.get(), "settings.session.limits")}</h3>
                        <div class="session-fields">
                        <label class="session-number-field"><span>{move || t(locale.get(), "settings.max_iter")}</span>
                            <input data-testid="max-iter" type="number" min="0" step="1"
                                on:input=move |ev| settings.update(|s| {
                                    if let Ok(value) = event_target_input(&ev).value().parse() {
                                        s.max_iter = value;
                                    }
                                })
                                on:change=move |_| autosave_settings.call(())
                                prop:value=move || settings.get().max_iter.to_string() />
                            <span class="settings-field-hint">{move || t(locale.get(), "settings.max_iter_hint")}</span>
                        </label>
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "settings.auto_continue")}</strong>
                                <span>{move || t(locale.get(), "settings.auto_continue_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="auto-continue-enabled" aria-label=move || t(locale.get(), "settings.auto_continue")
                                    prop:checked=move || settings.get().auto_continue
                                    on:change=move |ev| {
                                        settings.update(|current| current.auto_continue = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <label class="session-number-field session-dependent-field"><span>{move || t(locale.get(), "settings.auto_continue_limit")}</span>
                            <input data-testid="auto-continue-limit" type="number" disabled=move || !settings.get().auto_continue min="1" step="1"
                                on:input=move |ev| settings.update(|current| {
                                    if let Ok(value) = event_target_input(&ev).value().parse() {
                                        current.auto_continue_limit = value;
                                    }
                                })
                                on:change=move |_| autosave_settings.call(())
                                prop:value=move || settings.get().auto_continue_limit.to_string() />
                            <span class="settings-field-hint">{move || t(locale.get(), "settings.auto_continue_limit_hint")}</span>
                        </label>
                        </div>
                        <h3>{move || t(locale.get(), "settings.session.context")}</h3>
                        <div class="session-fields">
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "settings.auto_compact")}</strong>
                                <span>{move || t(locale.get(), "settings.auto_compact_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="auto-compact-enabled" aria-label=move || t(locale.get(), "settings.auto_compact")
                                    prop:checked=move || settings.get().auto_compact
                                    on:change=move |ev| {
                                        settings.update(|current| current.auto_compact = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <label class="session-number-field"><span>{move || t(locale.get(), "settings.auto_compact_percent")}</span>
                            <input data-testid="auto-compact-percent" type="number" min="10" max="95" step="1"
                                prop:disabled=move || !settings.get().auto_compact
                                on:input=move |ev| settings.update(|current| {
                                    if let Ok(value) = event_target_input(&ev).value().parse() {
                                        current.auto_compact_percent = value;
                                    }
                                })
                                on:change=move |_| autosave_settings.call(())
                                prop:value=move || settings.get().auto_compact_percent.to_string() />
                            <span class="settings-field-hint">{move || t(locale.get(), "settings.auto_compact_percent_hint")}</span>
                        </label>
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "settings.semantic_compact_on_model_switch")}</strong>
                                <span>{move || t(locale.get(), "settings.semantic_compact_on_model_switch_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="semantic-compact-on-model-switch" aria-label=move || t(locale.get(), "settings.semantic_compact_on_model_switch")
                                    prop:checked=move || settings.get().semantic_compact_on_model_switch
                                    on:change=move |ev| {
                                        settings.update(|current| current.semantic_compact_on_model_switch = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <label class="session-number-field"><span>{move || t(locale.get(), "settings.semantic_compact_idle_hours")}</span>
                            <input data-testid="semantic-compact-idle-hours" type="number" min="0" step="1"
                                on:input=move |ev| settings.update(|current| {
                                    if let Ok(value) = event_target_input(&ev).value().parse() {
                                        current.semantic_compact_idle_hours = value;
                                    }
                                })
                                on:change=move |_| autosave_settings.call(())
                                prop:value=move || settings.get().semantic_compact_idle_hours.to_string() />
                            <span class="settings-field-hint">{move || t(locale.get(), "settings.semantic_compact_idle_hours_hint")}</span>
                        </label>
                        </div>
                        <h3>{move || t(locale.get(), "settings.session.followup")}</h3>
                        <div class="session-fields">
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "settings.follow_up_questions")}</strong>
                                <span>{move || t(locale.get(), "settings.follow_up_questions_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="follow-up-questions-enabled" aria-label=move || t(locale.get(), "settings.follow_up_questions")
                                    prop:checked=move || settings.get().follow_up_questions
                                    on:change=move |ev| {
                                        settings.update(|current| current.follow_up_questions = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "settings.show_tips")}</strong>
                                <span>{move || t(locale.get(), "settings.show_tips_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="show-tips-enabled" aria-label=move || t(locale.get(), "settings.show_tips")
                                    prop:checked=move || settings.get().show_tips
                                    on:change=move |ev| {
                                        settings.update(|current| current.show_tips = event_target_checked(&ev));
                                        autosave_settings.call(());
                                    } />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        </div>
                        {autosave_status(settings_message)}
                        </section>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "environments").then(|| view! {
                    <div class="settings-pane settings-pane-list environment-settings-pane local-environment-pane" data-testid="environment-settings-pane">
                        <p class="settings-note">{move || t(locale.get(), "environments.hint")}</p>
                        <div class="environment-default-field">
                            <label>
                                {move || t(locale.get(), "environments.default_analysis")}
                                <DefaultAnalysisSelect
                                    locale=locale
                                    execution_contexts=execution_contexts
                                    default_execution_context=default_execution_context
                                    on_change=set_default_compute_resource
                                    test_id="default-analysis-environment".to_string()
                                />
                            </label>
                            <p class="settings-field-hint">{move || t(locale.get(), "environments.default_analysis_hint")}</p>
                        </div>
                        <section class="environment-group" data-testid="environment-local-group">
                            <div class="environment-group-head">
                                <h3>{move || t(locale.get(), "environments.local_heading")}</h3>
                                {is_windows().then(|| view! {
                                    <button type="button" on:click=move |_| import_wsl_contexts.call(())>
                                        {move || t(locale.get(), "contexts.import_wsl")}
                                    </button>
                                })}
                            </div>
                            {context_list(false)}
                        </section>
                        <section class="environment-group" data-testid="server-settings-group">
                            <div class="environment-group-head">
                                <h3>{move || t(locale.get(), "environments.servers_heading")}</h3>
                                <div class="environment-settings-actions">
                                    <button type="button" on:click=move |_| import_ssh_hosts.call(())>
                                        {move || t(locale.get(), "hosts.import")}
                                    </button>
                                    <button type="button" class="primary" on:click=move |_| open_add_host.call(())>
                                        {compose_icon("plus")}
                                        <span>{move || t(locale.get(), "hosts.add")}</span>
                                    </button>
                                </div>
                            </div>
                            {move || trust_cleanup_error.get().map(|error| view! {
                                <div class="settings-status fail" role="alert">
                                    {format!("{}: {error}", t(locale.get(), "environments.trust_cleanup_failed"))}
                                </div>
                            })}
                            {context_list(true)}
                        </section>
                        <crate::overlays::LocalEnvironmentPanel locale=locale bootstrap=bootstrap />
                    </div>
                }.into_view())}
                {specialist_transfer_dialog(
                    locale,
                    specialist_transfer,
                    settings_busy,
                    export_specialist,
                    confirm_specialist_import,
                )}
                {move || joining.get().then(|| view! {
                    <div class="overlay project-sync-join-overlay">
                        <div class="modal project-sync-join-modal" role="dialog"
                            aria-modal="true"
                            aria-label=move || t(locale.get(), "projects.sync.join_title")
                            aria-describedby="sync-join-hint">
                            <div class="ps-head">
                                <h2>{move || t(locale.get(), "projects.sync.join_title")}</h2>
                                <button type="button" class="ps-close"
                                    title=move || t(locale.get(), "projects.cancel")
                                    aria-label=move || t(locale.get(), "projects.cancel")
                                    on:click=move |_| joining.set(false)>{compose_icon("close")}</button>
                            </div>
                            <p id="sync-join-hint" class="project-sync-join-hint">
                                {move || t(locale.get(), "projects.sync.join_hint")}
                            </p>
                            <div class="project-sync-code-head">
                                <label for="sync-device-code">
                                    {move || t(locale.get(), "projects.sync.code_label")}
                                </label>
                                <button type="button" class="project-sync-guide" on:click=open_sync_guide>
                                    {compose_icon("doc")}
                                    <span>{move || t(locale.get(), "projects.sync.guide")}</span>
                                </button>
                            </div>
                            <textarea id="sync-device-code" data-testid="sync-device-code" rows="5"
                                autofocus=true autocomplete="off" spellcheck="false"
                                placeholder=move || t(locale.get(), "projects.sync.code_placeholder")
                                prop:value=move || join_code.get()
                                on:input=move |ev| join_code.set(event_target_value(&ev))></textarea>
                            {move || join_error.get().map(|message| view! {
                                <div class="settings-status fail" role="alert">{message}</div>
                            })}
                            <div class="row project-sync-join-actions">
                                <button type="button" disabled=move || join_busy.get()
                                    on:click=move |_| joining.set(false)>
                                    {move || t(locale.get(), "projects.cancel")}</button>
                                <button type="button" class="primary"
                                    disabled=move || join_busy.get() || join_code.get().trim().is_empty()
                                    on:click=join_project>{move || t(locale.get(), "projects.sync.join_action")}</button>
                            </div>
                        </div>
                    </div>
                })}
                {move || (settings_section.get() == "storage").then(|| view! {
                    <div class="settings-pane storage-settings-pane" data-testid="storage-settings-pane">
                        <section class="settings-card storage-preferences" data-testid="storage-preferences">
                            <label class="storage-workspace-field">
                                <strong>{move || t(locale.get(), "settings.workspace_dir")}</strong>
                                <input class="settings-path-input" data-testid="workspace-dir"
                                    on:input=move |ev| settings.update(|s| s.workspace_dir = event_target_input(&ev).value())
                                    on:change=move |_| autosave_settings.call(())
                                    prop:value=move || settings.get().workspace_dir
                                    placeholder=move || bootstrap.get().map(|b| b.workspace).unwrap_or_default() />
                                <span class="settings-field-hint">{move || t(locale.get(), "settings.workspace_dir_hint")}</span>
                            </label>
                            <div class="appearance-config-row">
                                <div>
                                    <strong id="storage-decentralized-label">{move || t(locale.get(), "settings.decentralized_project_storage")}</strong>
                                    <span>{move || t(locale.get(), "settings.decentralized_project_storage_hint")}</span>
                                </div>
                                <label class="toggle">
                                    <input type="checkbox" data-testid="decentralized-project-storage" aria-labelledby="storage-decentralized-label"
                                        prop:checked=move || settings.get().decentralized_project_storage
                                        on:change=move |ev| {
                                            settings.update(|current| current.decentralized_project_storage = event_target_checked(&ev));
                                            autosave_settings.call(());
                                        } />
                                    <span class="toggle-track" aria-hidden="true"></span>
                                </label>
                            </div>
                            {autosave_status(settings_message)}
                        </section>
                        <div class="settings-form-grid">
                            <div class="span-2 appearance-config-row">
                                <div>
                                    <strong>{move || t(locale.get(), "settings.storage.data_dir")}</strong>
                                    <span>{move || t(locale.get(), "settings.storage.data_dir_hint")}</span>
                                </div>
                            </div>
                            {move || match storage_usage.get() {
                                None => view! {
                                    <div class="span-2 settings-field-hint">
                                        {move || t(locale.get(), "settings.storage.loading")}
                                    </div>
                                }.into_view(),
                                Some(usage) => {
                                    let selected = storage_project.get();
                                    let selected_project = usage
                                        .projects
                                        .iter()
                                        .find(|project| project.id == selected)
                                        .cloned();
                                    let project_only = selected_project.is_some();
                                    let (path, entries, total_bytes) = match selected_project {
                                        Some(project) => (
                                            project.path,
                                            vec![StorageEntry {
                                                key: "workspace".into(),
                                                bytes: project.bytes,
                                            }],
                                            project.bytes,
                                        ),
                                        None => (
                                            usage.data_dir.clone(),
                                            usage.entries.clone(),
                                            usage.total_bytes,
                                        ),
                                    };
                                    let total = total_bytes.max(1);
                                    let projects = usage.projects.clone();
                                    let all_bytes = format_bytes(usage.total_bytes);
                                    let loc = locale.get();
                                    view! {
                                        <div class="span-2 storage-block">
                                            {(!projects.is_empty()).then(|| view! {
                                                <section class="storage-project-section">
                                                    <div class="storage-project-heading">
                                                        <strong>{t(loc, "settings.storage.projects")}</strong>
                                                        <span>{t(loc, "settings.storage.select_project")}</span>
                                                    </div>
                                                    <div class="storage-project-list" data-testid="storage-project-list">
                                                        <button type="button" class="storage-project-row"
                                                            class:active=move || storage_project.get().is_empty()
                                                            aria-pressed=move || storage_project.get().is_empty().to_string()
                                                            on:click=move |_| storage_project.set(String::new())>
                                                            <span class="storage-project-main">
                                                                <span class="storage-project-name">
                                                                    {t(loc, "settings.storage.all_projects")}
                                                                </span>
                                                            </span>
                                                            <span class="storage-project-bytes">{all_bytes}</span>
                                                        </button>
                                                        {projects.into_iter().map(|project| {
                                                            let id = project.id;
                                                            let active_id = id.clone();
                                                            let pressed_id = id.clone();
                                                            let select_id = id.clone();
                                                            let path_title = project.path.clone();
                                                            view! {
                                                                <button type="button" class="storage-project-row"
                                                                    class:active=move || storage_project.get() == active_id
                                                                    data-project-id=id
                                                                    aria-pressed=move || (storage_project.get() == pressed_id).to_string()
                                                                    on:click=move |_| storage_project.set(select_id.clone())>
                                                                    <span class="storage-project-main">
                                                                        <span class="storage-project-name">{project.name}</span>
                                                                        <code class="storage-project-path" title=path_title>
                                                                            {project.path}
                                                                        </code>
                                                                    </span>
                                                                    <span class="storage-project-bytes">
                                                                        {format_bytes(project.bytes)}
                                                                    </span>
                                                                </button>
                                                            }
                                                        }).collect_view()}
                                                    </div>
                                                </section>
                                            })}
                                            <code class="storage-path">{path}</code>
                                            {project_only.then(|| view! {
                                                <span class="settings-field-hint">
                                                    {t(loc, "settings.storage.project_hint")}
                                                </span>
                                            })}
                                            <div class="storage-bar">
                                                {entries.iter().filter(|entry| entry.bytes > 0).map(|entry| {
                                                    let pct = entry.bytes as f64 / total as f64 * 100.0;
                                                    view! {
                                                        <span class=format!("storage-seg storage-seg-{}", entry.key)
                                                            style:width=format!("{pct:.2}%")
                                                            title=format!("{} {}", t(loc, storage_entry_label_key(&entry.key)), format_bytes(entry.bytes))>
                                                        </span>
                                                    }
                                                }).collect_view()}
                                            </div>
                                            <div class="storage-legend">
                                                {entries.iter().map(|entry| view! {
                                                    <div class="storage-legend-row">
                                                        <span class=format!("storage-dot storage-seg-{}", entry.key) aria-hidden="true"></span>
                                                        <span class="storage-legend-label">{t(loc, storage_entry_label_key(&entry.key))}</span>
                                                        <span class="storage-legend-bytes">{format_bytes(entry.bytes)}</span>
                                                    </div>
                                                }).collect_view()}
                                                <div class="storage-legend-row storage-legend-total">
                                                    <span class="storage-dot" aria-hidden="true"></span>
                                                    <span class="storage-legend-label">{t(loc, "settings.storage.total")}</span>
                                                    <span class="storage-legend-bytes">{format_bytes(total_bytes)}</span>
                                                </div>
                                            </div>
                                        </div>
                                    }.into_view()
                                }
                            }}
                        </div>
                    </div>
                })}
                {move || (settings_section.get() == "usage").then(|| view! {
                    <div class="settings-pane settings-usage-pane" data-testid="usage-pane">
                        {move || match token_usage.get() {
                            None => view! {
                                <div class="settings-field-hint">
                                    {move || t(locale.get(), "settings.usage.loading")}
                                </div>
                            }.into_view(),
                            Some(overview) if overview.workspaces.is_empty() => view! {
                                <div class="settings-field-hint">
                                    {move || t(locale.get(), "settings.usage.empty")}
                                </div>
                            }.into_view(),
                            Some(overview) => {
                                let loc = locale.get();
                                let tokens = |n: i64| crate::fmt_tokens(n.max(0) as u64);
                                if let Some(workspace) = selected_usage_workspace.get() {
                                    let totals = (
                                        workspace.input,
                                        workspace.output,
                                        workspace.reasoning,
                                        workspace.cached,
                                    );
                                    let workspace_name = if workspace.name.trim().is_empty() {
                                        workspace.project_id.clone()
                                    } else {
                                        workspace.name.clone()
                                    };
                                    view! {
                                        <div class="usage-detail-head">
                                            <button type="button" class="btn-ghost" data-testid="usage-back"
                                                on:click=move |_| {
                                                    usage_session_page.set(0);
                                                    session_token_usage.set(None);
                                                    selected_usage_workspace.set(None);
                                                }>
                                                <span aria-hidden="true">{crate::app_support::compose_icon("arrow-left")}</span>
                                                {t(loc, "settings.usage.all_workspaces")}
                                            </button>
                                            <div class="usage-detail-title">
                                                <strong>{workspace_name}</strong>
                                                {(!workspace.workspace_dir.is_empty()).then(|| view! {
                                                    <span title=workspace.workspace_dir.clone()>{workspace.workspace_dir.clone()}</span>
                                                })}
                                            </div>
                                        </div>
                                        {usage_summary_view(loc, totals)}
                                        {move || match session_token_usage.get() {
                                            None => view! {
                                                <div class="settings-field-hint">
                                                    {t(locale.get(), "settings.usage.loading")}
                                                </div>
                                            }.into_view(),
                                            Some(page) if page.items.is_empty() => view! {
                                                <div class="settings-field-hint">
                                                    {t(locale.get(), "settings.usage.sessions_empty")}
                                                </div>
                                            }.into_view(),
                                            Some(page) => {
                                                let loc = locale.get();
                                                let current_page = usage_session_page.get();
                                                let page_count = (page.total.max(0) as usize)
                                                    .div_ceil(USAGE_SESSION_PAGE_SIZE)
                                                    .max(1);
                                                view! {
                                                    <div class="usage-table" data-testid="usage-session-table">
                                                        <div class="usage-row usage-row-head">
                                                            <span>{t(loc, "settings.usage.session")}</span>
                                                            <span class="usage-num">{t(loc, "settings.usage.input")}</span>
                                                            <span class="usage-num">{t(loc, "settings.usage.output")}</span>
                                                            <span class="usage-num">{t(loc, "settings.usage.reasoning")}</span>
                                                            <span class="usage-num">{t(loc, "settings.usage.cached")}</span>
                                                        </div>
                                                        {page.items.into_iter().map(|row| view! {
                                                            <div class="usage-row" data-testid="usage-session-row" data-session-id=row.id>
                                                                <span class="usage-session">
                                                                    <span class="usage-session-title">{row.title}</span>
                                                                    <span class="usage-session-when">{format_relative_time(row.updated_at, loc)}</span>
                                                                </span>
                                                                <span class="usage-num">{tokens(row.input)}</span>
                                                                <span class="usage-num">{tokens(row.output)}</span>
                                                                <span class="usage-num">{tokens(row.reasoning)}</span>
                                                                <span class="usage-num">{tokens(row.cached)}</span>
                                                            </div>
                                                        }).collect_view()}
                                                    </div>
                                                    {(page_count > 1).then(|| view! {
                                                        <div class="usage-pagination" data-testid="usage-pagination">
                                                            <button type="button" class="btn-ghost"
                                                                disabled=(current_page == 0).then_some("")
                                                                on:click=move |_| usage_session_page.update(|page| {
                                                                    *page = page.saturating_sub(1);
                                                                })>
                                                                {t(loc, "settings.usage.previous")}
                                                            </button>
                                                            <span>{tf(loc, "settings.usage.page", &[
                                                                ("page", &(current_page + 1).to_string()),
                                                                ("pages", &page_count.to_string()),
                                                            ])}</span>
                                                            <button type="button" class="btn-ghost"
                                                                disabled=(current_page + 1 >= page_count).then_some("")
                                                                on:click=move |_| usage_session_page.update(|page| {
                                                                    *page = (*page + 1).min(page_count - 1);
                                                                })>
                                                                {t(loc, "settings.usage.next")}
                                                            </button>
                                                        </div>
                                                    })}
                                                }.into_view()
                                            }
                                        }}
                                    }.into_view()
                                } else {
                                    let totals = overview.workspaces.iter().fold(
                                        (0i64, 0i64, 0i64, 0i64),
                                        |acc, row| (
                                            acc.0 + row.input,
                                            acc.1 + row.output,
                                            acc.2 + row.reasoning,
                                            acc.3 + row.cached,
                                        ),
                                    );
                                    let activity_cells = usage_activity_cells(
                                        &overview.days,
                                        usage_activity_mode.get(),
                                    );
                                    let activity_months = usage_activity_months(&overview.days);
                                    let model_slices = usage_model_slices(
                                        &overview.models,
                                        &models.get(),
                                        &t(loc, "settings.usage.unknown_model"),
                                        &t(loc, "settings.usage.other_models"),
                                    );
                                    let model_total = model_slices
                                        .iter()
                                        .map(|slice| slice.tokens)
                                        .sum::<i64>();
                                    let model_gradient = usage_model_gradient(&model_slices);
                                    let tool_rows = usage_tool_rank_rows(
                                        &overview.tools,
                                        &t(loc, "settings.usage.other_tools"),
                                    );
                                    let tool_total =
                                        tool_rows.iter().map(|row| row.calls).sum::<i64>();
                                    let tool_max = tool_rows
                                        .iter()
                                        .map(|row| row.calls)
                                        .max()
                                        .unwrap_or(0)
                                        .max(1);
                                    view! {
                                        <p class="settings-field-hint">{t(loc, "settings.usage.hint")}</p>
                                        {usage_summary_view(loc, totals)}
                                        <section class="usage-card usage-activity-card" data-testid="usage-activity">
                                            <div class="usage-card-head">
                                                <div>
                                                    <h3>{t(loc, "settings.usage.activity")}</h3>
                                                    <p>{t(loc, "settings.usage.activity_hint")}</p>
                                                </div>
                                                <div class="usage-mode-tabs" role="group"
                                                    aria-label=t(loc, "settings.usage.activity")>
                                                    {[
                                                        (UsageActivityMode::Daily, "settings.usage.daily"),
                                                        (UsageActivityMode::Weekly, "settings.usage.weekly"),
                                                        (UsageActivityMode::Cumulative, "settings.usage.cumulative"),
                                                    ].into_iter().map(|(mode, key)| view! {
                                                        <button type="button"
                                                            class:active=move || usage_activity_mode.get() == mode
                                                            aria-pressed=move || if usage_activity_mode.get() == mode {
                                                                "true"
                                                            } else {
                                                                "false"
                                                            }
                                                            on:click=move |_| usage_activity_mode.set(mode)>
                                                            {t(loc, key)}
                                                        </button>
                                                    }).collect_view()}
                                                </div>
                                            </div>
                                            <div class="usage-activity-scroll">
                                                <div class="usage-activity-months" aria-hidden="true">
                                                    {activity_months.into_iter().map(|(week, month)| view! {
                                                        <span style=format!("grid-column:{}", week + 1)>
                                                            {usage_month_label(month, loc)}
                                                        </span>
                                                    }).collect_view()}
                                                </div>
                                                <div class="usage-activity-grid" aria-label=t(loc, "settings.usage.activity")>
                                                    {activity_cells.into_iter().map(|cell| {
                                                        let title = if cell.future {
                                                            String::new()
                                                        } else {
                                                            tf(loc, "settings.usage.activity_tooltip", &[
                                                                ("period", &cell.period),
                                                                ("tokens", &tokens(cell.tokens)),
                                                            ])
                                                        };
                                                        view! {
                                                            <span class=format!("usage-activity-cell level-{}", cell.level)
                                                                class:future=cell.future title=title aria-hidden="true"></span>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            </div>
                                        </section>
                                        <div class="usage-overview-grid">
                                            <div class="usage-left-stack">
                                            <section class="usage-card usage-model-card" data-testid="usage-model-share">
                                                <div class="usage-card-head">
                                                    <div>
                                                        <h3>{t(loc, "settings.usage.model_share")}</h3>
                                                        <p>{t(loc, "settings.usage.model_share_hint")}</p>
                                                    </div>
                                                </div>
                                                {if model_slices.is_empty() {
                                                    view! {
                                                        <p class="settings-field-hint">{t(loc, "settings.usage.models_empty")}</p>
                                                    }.into_view()
                                                } else {
                                                    let slices_for_legend = model_slices.clone();
                                                    view! {
                                                        <div class="usage-model-body">
                                                            <div class="usage-model-pie" style=format!("background:{model_gradient}")
                                                                role="img" aria-label=t(loc, "settings.usage.model_share")>
                                                                <span>
                                                                    <strong>{tokens(model_total)}</strong>
                                                                    <small>{t(loc, "settings.usage.tokens")}</small>
                                                                </span>
                                                            </div>
                                                            <div class="usage-model-legend">
                                                                {slices_for_legend.into_iter().map(|slice| {
                                                                    let pct = slice.tokens as f64 / model_total.max(1) as f64 * 100.0;
                                                                    view! {
                                                                        <div class="usage-model-row" data-testid="usage-model-row">
                                                                            <i style:background=slice.color></i>
                                                                            <span title=slice.label.clone()>{slice.label}</span>
                                                                            <strong>{format!("{pct:.1}%")}</strong>
                                                                            <small>{tokens(slice.tokens)}</small>
                                                                        </div>
                                                                    }
                                                                }).collect_view()}
                                                            </div>
                                                        </div>
                                                    }.into_view()
                                                }}
                                            </section>
                                            <section class="usage-card usage-tool-rank-card" data-testid="usage-tool-rank">
                                                <div class="usage-card-head">
                                                    <div>
                                                        <h3>{t(loc, "settings.usage.tool_rank")}</h3>
                                                        <p>{t(loc, "settings.usage.tool_rank_hint")}</p>
                                                    </div>
                                                </div>
                                                {if tool_rows.is_empty() {
                                                    view! {
                                                        <p class="settings-field-hint">{t(loc, "settings.usage.tools_empty")}</p>
                                                    }.into_view()
                                                } else {
                                                    view! {
                                                        <div class="usage-tool-rank-list">
                                                            {tool_rows.into_iter().enumerate().map(|(index, row)| {
                                                                let pct = row.calls as f64
                                                                    / tool_total.max(1) as f64
                                                                    * 100.0;
                                                                let width = row.calls as f64
                                                                    / tool_max as f64
                                                                    * 100.0;
                                                                let badge = match row.kind.as_str() {
                                                                    "skill" => t(loc, "settings.usage.tool_kind_skill"),
                                                                    "mcp" => t(loc, "settings.usage.tool_kind_mcp"),
                                                                    _ => t(loc, "settings.usage.other_tools"),
                                                                };
                                                                view! {
                                                                    <div class="usage-tool-rank-row" data-testid="usage-tool-rank-row">
                                                                        <span class="usage-tool-rank-index">{index + 1}</span>
                                                                        <span class=format!("usage-tool-rank-badge kind-{}", row.kind)>{badge}</span>
                                                                        <div class="usage-tool-rank-main">
                                                                            <div class="usage-tool-rank-meta">
                                                                                <span title=row.name.clone()>{row.name}</span>
                                                                                <strong>{format!("{pct:.1}%")}</strong>
                                                                                <small>{row.calls}</small>
                                                                            </div>
                                                                            <div class="usage-tool-rank-track" aria-hidden="true">
                                                                                <i style=format!(
                                                                                    "width:{width:.1}%;background:{}",
                                                                                    row.color
                                                                                )></i>
                                                                            </div>
                                                                        </div>
                                                                    </div>
                                                                }
                                                            }).collect_view()}
                                                        </div>
                                                    }.into_view()
                                                }}
                                            </section>
                                            </div>
                                            <section class="usage-card usage-workspaces-card">
                                                <div class="usage-card-head">
                                                    <div>
                                                        <h3>{t(loc, "settings.usage.workspaces")}</h3>
                                                        <p>{t(loc, "settings.usage.workspaces_hint")}</p>
                                                    </div>
                                                </div>
                                                <div class="usage-table">
                                                    <div class="usage-row usage-row-head">
                                                        <span>{t(loc, "settings.usage.workspace")}</span>
                                                        <span class="usage-num">{t(loc, "settings.usage.input")}</span>
                                                        <span class="usage-num">{t(loc, "settings.usage.output")}</span>
                                                        <span class="usage-num">{t(loc, "settings.usage.reasoning")}</span>
                                                        <span class="usage-num">{t(loc, "settings.usage.cached")}</span>
                                                    </div>
                                                    {overview.workspaces.into_iter().map(|row| {
                                                        let selected = row.clone();
                                                        let name = if row.name.trim().is_empty() {
                                                            row.project_id.clone()
                                                        } else {
                                                            row.name.clone()
                                                        };
                                                        let sessions = tf(loc, "settings.usage.sessions", &[
                                                            ("n", &row.session_count.max(0).to_string()),
                                                        ]);
                                                        view! {
                                                            <button type="button" class="usage-row usage-workspace-row"
                                                                data-testid="usage-workspace-row"
                                                                data-workspace-id=row.project_id
                                                                aria-label=tf(loc, "settings.usage.open_workspace", &[("name", &name)])
                                                                on:click=move |_| {
                                                                    usage_session_page.set(0);
                                                                    session_token_usage.set(None);
                                                                    selected_usage_workspace.set(Some(selected.clone()));
                                                                }>
                                                                <span class="usage-session">
                                                                    <span class="usage-session-title">{name}</span>
                                                                    <span class="usage-session-when">
                                                                        {sessions}" · "{format_relative_time(row.updated_at, loc)}
                                                                    </span>
                                                                    {(!row.workspace_dir.is_empty()).then(|| view! {
                                                                        <span class="usage-workspace-path" title=row.workspace_dir.clone()>{row.workspace_dir}</span>
                                                                    })}
                                                                </span>
                                                                <span class="usage-num">{tokens(row.input)}</span>
                                                                <span class="usage-num">{tokens(row.output)}</span>
                                                                <span class="usage-num">{tokens(row.reasoning)}</span>
                                                                <span class="usage-num">{tokens(row.cached)}</span>
                                                            </button>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            </section>
                                        </div>
                                    }.into_view()
                                }
                            }
                        }}
                        <crate::perf_view::PerformanceDiagnosticsPanel locale=locale />
                    </div>
                })}
                {move || (settings_section.get() == "appearance").then(|| view! {
                    <div class="settings-pane settings-appearance-pane">
                        <div class="appearance-layout">
                        <div class="appearance-controls">
                        <section class="settings-card appearance-theme-section">
                            <h3>{move || t(locale.get(), "appearance.theme")}</h3>
                            <div class="theme-mode-grid" role="radiogroup"
                                aria-label=move || t(locale.get(), "appearance.theme")>
                                {[
                                    ("system", "appearance.system", "theme-preview-system"),
                                    ("light", "appearance.light", "theme-preview-light"),
                                    ("dark", "appearance.dark", "theme-preview-dark"),
                                ].into_iter().map(|(mode, label_key, preview_class)| view! {
                                    <button type="button"
                                        class="theme-mode-card"
                                        class:active=move || theme_mode.get() == mode
                                        aria-pressed=move || theme_mode.get() == mode
                                        data-testid=format!("theme-mode-{mode}")
                                        on:click=move |_| theme_mode.set(mode.into())>
                                        <span class=format!("theme-mode-preview {preview_class}") aria-hidden="true">
                                            <span class="theme-preview-window">
                                                <span class="theme-preview-sidebar"></span>
                                                <span class="theme-preview-content">
                                                    <i></i><i></i><i></i>
                                                </span>
                                            </span>
                                        </span>
                                        <span>{move || t(locale.get(), label_key)}</span>
                                    </button>
                                }).collect_view()}
                            </div>
                        </section>
                        {move || {
                            let dark = theme_mode.get() == "dark";
                            let palette = if dark { dark_palette.get() } else { light_palette.get() };
                            let (accent, background, foreground) = appearance_palette_meta(dark, &palette);
                            // Matches --on-clay: dark ink on the light accents of dark palettes.
                            let accent_ink = if dark { "#0B1513" } else { "#FFFFFF" };
                            let background_ink = if dark { "#FFFFFF" } else { "#1F2328" };
                            let foreground_ink = if dark { "#1F2328" } else { "#FFFFFF" };
                            let options = appearance_palette_options(dark);
                            view! {
                                <section class="appearance-config-card">
                                    <div class="appearance-config-head">
                                        <strong>{t(locale.get(), if dark { "appearance.dark_theme" } else { "appearance.light_theme" })}</strong>
                                        <select data-testid="appearance-palette-select"
                                            aria-label=t(locale.get(), "appearance.palette")
                                            on:change=move |ev| {
                                                let value = dom_value(&ev);
                                                if dark { dark_palette.set(value); } else { light_palette.set(value); }
                                            }>
                                            {options.into_iter().map(|(value, name)| view! {
                                                <option value=value
                                                    prop:selected=move || if dark {
                                                        dark_palette.get() == value
                                                    } else {
                                                        light_palette.get() == value
                                                    }>{name}</option>
                                            }).collect_view()}
                                        </select>
                                    </div>
                                    <div class="appearance-config-row">
                                        <strong>{t(locale.get(), "appearance.accent")}</strong>
                                        <output class="appearance-color-value" style=format!("--appearance-color:{accent};--appearance-ink:{accent_ink}")><i></i>{accent}</output>
                                    </div>
                                    <div class="appearance-config-row">
                                        <strong>{t(locale.get(), "appearance.background")}</strong>
                                        <output class="appearance-color-value" style=format!("--appearance-color:{background};--appearance-ink:{background_ink}")><i></i>{background}</output>
                                    </div>
                                    <div class="appearance-config-row">
                                        <strong>{t(locale.get(), "appearance.foreground")}</strong>
                                        <output class="appearance-color-value" style=format!("--appearance-color:{foreground};--appearance-ink:{foreground_ink}")><i></i>{foreground}</output>
                                    </div>
                                </section>
                            }
                        }}
                        <section class="settings-card appearance-font-card"><h3>{move || t(locale.get(), "appearance.fonts")}</h3>
                                    <div class="appearance-config-row">
                                        <div>
                                            <strong>{move || t(locale.get(), "appearance.ui_font_size")}</strong>
                                            <span>{move || t(locale.get(), "appearance.ui_font_size_hint")}</span>
                                        </div>
                                        <label class="font-size-control">
                                            <input type="range" min="0" max="30" step="1"
                                                aria-label=t(locale.get(), "appearance.ui_font_size")
                                                prop:value=move || ui_font_size.get().to_string()
                                                on:input=move |ev| ui_font_size.set(event_target_value(&ev).parse().unwrap_or(14)) />
                                            <output>{move || format!("{} px", ui_font_size.get())}</output>
                                        </label>
                                    </div>
                                    <div class="appearance-config-row">
                                        <div>
                                            <strong>{move || t(locale.get(), "appearance.ui_font_family")}</strong>
                                            <span>{move || t(locale.get(), "appearance.ui_font_family_hint")}</span>
                                        </div>
                                        <input type="text" class="appearance-font-input" data-testid="appearance-ui-font"
                                            aria-label=t(locale.get(), "appearance.ui_font_family")
                                            placeholder="Inter"
                                            prop:value=move || ui_font_family.get()
                                            on:input=move |ev| ui_font_family.set(event_target_value(&ev)) />
                                    </div>
                                    <div class="appearance-config-row">
                                        <div>
                                            <strong>{move || t(locale.get(), "appearance.code_font_size")}</strong>
                                            <span>{move || t(locale.get(), "appearance.code_font_size_hint")}</span>
                                        </div>
                                        <label class="font-size-control">
                                            <input type="range" min="0" max="30" step="1"
                                                aria-label=t(locale.get(), "appearance.code_font_size")
                                                prop:value=move || code_font_size.get().to_string()
                                                on:input=move |ev| code_font_size.set(event_target_value(&ev).parse().unwrap_or(12)) />
                                            <output>{move || format!("{} px", code_font_size.get())}</output>
                                        </label>
                                    </div>
                                    <div class="appearance-config-row">
                                        <div>
                                            <strong>{move || t(locale.get(), "appearance.code_font_family")}</strong>
                                            <span>{move || t(locale.get(), "appearance.code_font_family_hint")}</span>
                                        </div>
                                            <input type="text" class="appearance-font-input" data-testid="appearance-code-font"
                                            aria-label=t(locale.get(), "appearance.code_font_family")
                                            placeholder="JetBrains Mono"
                                            prop:value=move || code_font_family.get()
                                            on:input=move |ev| code_font_family.set(event_target_value(&ev)) />
                                    </div>
                        </section>
                        </div>
                        <section class="settings-card appearance-live-preview" data-testid="appearance-live-preview">
                            <h3>{move || t(locale.get(), "appearance.live_preview")}</h3>
                            <p class="settings-field-hint">{move || t(locale.get(), "appearance.instant")}</p>
                            <div class="appearance-chat-preview">
                                <div class="appearance-preview-user">{move || t(locale.get(), "appearance.preview_question")}</div>
                                <div class="appearance-preview-answer"><strong>{move || t(locale.get(), "appearance.preview_heading")}</strong>
                                    <p>{move || t(locale.get(), "appearance.preview_answer")}</p>
                                    <code>"summary(data)"</code>
                                </div>
                            </div>
                            <h4>{move || t(locale.get(), "appearance.preview_diff")}</h4>
                        <div class="appearance-diff-preview" aria-hidden="true">
                            <div class="appearance-diff-column is-removed">
                                <div><b>"1"</b><code><em>"const"</em> " themePreview: "<i>"ThemeConfig"</i>" = {"</code></div>
                                <div><b>"2"</b><code>"  surface: "<span>"\"sidebar\""</span>","</code></div>
                                <div><b>"3"</b><code>"  accent: "<span>"\"#2563eb\""</span>","</code></div>
                                <div><b>"4"</b><code>"  contrast: "<strong>"42"</strong>","</code></div>
                                <div><b>"5"</b><code>"};"</code></div>
                            </div>
                            <div class="appearance-diff-column is-added">
                                <div><b>"1"</b><code><em>"const"</em> " themePreview: "<i>"ThemeConfig"</i>" = {"</code></div>
                                <div><b>"2"</b><code>"  surface: "<span>"\"sidebar-elevated\""</span>","</code></div>
                                <div><b>"3"</b><code>"  accent: "<span>"\"#0ea5e9\""</span>","</code></div>
                                <div><b>"4"</b><code>"  contrast: "<strong>"68"</strong>","</code></div>
                                <div><b>"5"</b><code>"};"</code></div>
                            </div>
                        </div>
                        </section>
                        </div>
                        <section class="settings-card pet-settings-pane" data-testid="pet-settings">
                        <h3 class="pet-settings-heading">{move || t(locale.get(), "settings.nav.pet")}</h3>
                        <div class="pet-settings-hero">
                            <div class="pet-settings-preview" class:empty=move || pet_status.get().asset.is_none()>
                                {move || pet_status.get().asset.is_none().then(|| compose_icon("circle-help"))}
                                {move || pet_status.get().asset.map(|asset| {
                                    let style = format!("background-image:url('{}')", asset.spritesheet_data_url);
                                    view! { <span class="pet-settings-sprite" style=style aria-hidden="true"></span> }
                                })}
                            </div>
                            <div class="pet-settings-copy">
                                <h3>{move || pet_status.get().asset.map(|asset| asset.display_name).unwrap_or_else(|| t(locale.get(), "pet.not_configured").into())}</h3>
                                <p>{move || pet_status.get().asset.map(|asset| asset.description).filter(|text| !text.is_empty()).unwrap_or_else(|| t(locale.get(), "pet.description").into())}</p>
                                {move || pet_status.get().asset.map(|asset| view! {
                                    <div class="pet-settings-meta">
                                        <code>{asset.id}</code>
                                        <span>{format!("v{}", asset.sprite_version_number)}</span>
                                        <code title=pet_status.get().directory>{pet_status.get().directory}</code>
                                    </div>
                                })}
                            </div>
                        </div>
                        <div class="appearance-config-card pet-config-card">
                            <div class="appearance-config-row">
                                <div>
                                    <strong>{move || t(locale.get(), "pet.enabled")}</strong>
                                    <span>{move || t(locale.get(), "pet.enabled_hint")}</span>
                                </div>
                                <label class="toggle">
                                    <input type="checkbox" data-testid="pet-enabled"
                                        prop:checked=move || settings.get().pet_enabled
                                        on:change=move |ev| {
                                            settings.update(|current| current.pet_enabled = event_target_checked(&ev));
                                            autosave_settings.call(());
                                        } />
                                    <span class="toggle-track" aria-hidden="true"></span>
                                </label>
                            </div>
                            <div class="pet-directory-row">
                                <label>{move || t(locale.get(), "pet.directory")}
                                    <div class="settings-path-row">
                                        <input class="settings-path-input" data-testid="pet-directory"
                                            prop:value=move || settings.get().pet_directory
                                            placeholder=move || t(locale.get(), "pet.directory_placeholder")
                                            on:input=move |ev| settings.update(|current| current.pet_directory = event_target_input(&ev).value())
                                            on:change=move |_| autosave_settings.call(()) />
                                        <button type="button" class="settings-add-btn" data-testid="pet-choose"
                                            on:click=choose_pet_directory>
                                            {move || t(locale.get(), "projects.choose_dir")}
                                        </button>
                                    </div>
                                    <span class="settings-field-hint">{move || t(locale.get(), "pet.directory_hint")}</span>
                                </label>
                            </div>
                        </div>
                        {move || pet_status.get().error.map(|error| view! {
                            <div class="settings-status fail">{error}</div>
                        })}
                        {autosave_status(settings_message)}
                        </section>
                        <details class="appearance-config-card appearance-custom-css-card" data-testid="appearance-custom-css-card">
                            <summary data-testid="appearance-custom-css-summary">{move || t(locale.get(), "appearance.custom_css")}<span class="settings-field-hint">"CSS"</span></summary>
                            <div class="appearance-custom-css-head">
                                <div class="appearance-config-row">
                                    <strong>{move || t(locale.get(), "appearance.custom_css")}</strong>
                                    <div class="appearance-custom-css-actions">
                                        <label class="appearance-custom-css-import">
                                            <input
                                                type="file"
                                                accept=".css,text/css"
                                                data-testid="appearance-custom-css-file"
                                                on:change=move |ev| import_custom_css_from_input(&ev, custom_css)
                                            />
                                            {compose_icon("upload")}
                                            {move || t(locale.get(), "appearance.custom_css_import")}
                                        </label>
                                        <button type="button" data-testid="appearance-custom-css-clear"
                                            disabled=move || custom_css.get().is_empty()
                                            on:click=move |_| custom_css.set(String::new())>
                                            {move || t(locale.get(), "appearance.custom_css_clear")}
                                        </button>
                                    </div>
                                </div>
                                <div class="appearance-custom-css-meta">
                                    <span>{move || t(locale.get(), "appearance.custom_css_hint")}</span>
                                    <span data-testid="appearance-custom-css-status">
                                        {move || tf(locale.get(), "appearance.custom_css_bytes", &[("n", &custom_css.get().len().to_string())])}
                                    </span>
                                </div>
                            </div>
                            <textarea
                                data-testid="appearance-custom-css"
                                spellcheck="false"
                                aria-label=move || t(locale.get(), "appearance.custom_css")
                                prop:value=move || custom_css.get()
                                on:input=move |ev| custom_css.set(event_target_value(&ev))>
                            </textarea>
                        </details>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "models").then(|| {
                    if acp_form_open.get() {
                        view! {
                            <div class="settings-pane settings-pane-subpage acp-agents-pane" data-testid="acp-agents-settings">
                                <div class="conn-form model-form">
                                    <div class="settings-form-grid">
                                        <label class="span-2">{move || t(locale.get(), "models.acp_label")}
                                            <input data-testid="acp-agent-label"
                                                prop:value=move || acp_form.get().map(|f| f.label.clone()).unwrap_or_default()
                                                on:input=move |ev| acp_form.update(|o| if let Some(o)=o { o.label = event_target_value(&ev); }) /></label>
                                        <label class="span-2">{move || t(locale.get(), "models.acp_command")}
                                            <input data-testid="acp-agent-command"
                                                prop:value=move || acp_form.get().map(|f| f.command.clone()).unwrap_or_default()
                                                on:input=move |ev| acp_form.update(|o| if let Some(o)=o { o.command = event_target_value(&ev); }) /></label>
                                        <label class="span-2">{move || t(locale.get(), "models.acp_args")}
                                            <textarea data-testid="acp-agent-args" rows="5"
                                                prop:value=move || acp_form.get().map(|f| f.args.join("\n")).unwrap_or_default()
                                                on:input=move |ev| acp_form.update(|o| if let Some(o)=o {
                                                    o.args = event_target_value(&ev).split('\n').map(|arg| arg.to_string()).collect();
                                                })></textarea></label>
                                    </div>
                                    <span class="hint">{move || t(locale.get(), "models.acp_subpage_hint")}</span>
                                    {move || acp_form_msg.get().map(|(ok, text)| view! {
                                        <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                                    })}
                                    <div class="row settings-footer">
                                        <button type="button" disabled=move || settings_busy.get() on:click=move |_| {
                                            acp_form.set(None);
                                            acp_form_msg.set(None);
                                        }>{move || t(locale.get(), "settings.cancel")}</button>
                                        <button type="button" class="primary" data-testid="save-acp-agent" disabled=move || settings_busy.get()
                                            on:click=move |_| {
                                                let Some(mut profile) = acp_form.get() else { return; };
                                                profile.label = profile.label.trim().to_string();
                                                profile.command = profile.command.trim().to_string();
                                                if profile.label.is_empty() || profile.command.is_empty() {
                                                    acp_form_msg.set(Some((false, t(locale.get(), "models.acp_required").to_string())));
                                                    return;
                                                }
                                                let saved = t(locale.get(), "models.acp_saved").to_string();
                                                spawn_local(async move {
                                                    settings_busy.set(true);
                                                    let arg = to_value(&serde_json::json!({ "profile": profile })).unwrap();
                                                    match invoke_checked("save_acp_agent", arg).await {
                                                        Ok(value) => match serde_wasm_bindgen::from_value::<Vec<AcpAgentProfile>>(value) {
                                                            Ok(list) => {
                                                                acp_agents.set(list);
                                                                acp_form.set(None);
                                                                acp_form_msg.set(Some((true, saved)));
                                                                show_acp_agents.set(true);
                                                            }
                                                            Err(error) => {
                                                                acp_form_msg.set(Some((false, error.to_string())));
                                                            }
                                                        },
                                                        Err(error) => {
                                                            acp_form_msg.set(Some((false, js_error_text(error))));
                                                        }
                                                    }
                                                    settings_busy.set(false);
                                                });
                                            }>{move || t(locale.get(), "models.acp_save")}</button>
                                    </div>
                                </div>
                            </div>
                        }.into_view()
                    } else if codex_login_open.get() {
                        codex_login_pane(locale, codex_login, codex_poll_gen, models, settings_busy, close_settings_subpage).into_view()
                    } else if model_form_open.get() {
                        if subscription_model_edit.get() {
                            view! {
                                <div class="settings-pane settings-pane-subpage" data-testid="subscription-model-form">
                                    <div class="conn-form subscription-login">
                                        <p class="hint">{move || t(locale.get(), "subscriptions.managed")}</p>
                                        <div class="settings-form-grid">
                                            <label>{move || t(locale.get(), "settings.model")}
                                                <input data-testid="subscription-model-id" prop:value=move || model_form.get().map(|f| f.model).unwrap_or_default()
                                                    on:input=move |ev| model_form.update(|f| if let Some(f)=f { f.model = event_target_value(&ev); }) />
                                            </label>
                                            <label>{move || t(locale.get(), "settings.label")}
                                                <input data-testid="subscription-model-label" prop:value=move || model_form.get().map(|f| f.label).unwrap_or_default()
                                                    on:input=move |ev| model_form.update(|f| if let Some(f)=f { f.label = event_target_value(&ev); }) />
                                            </label>
                                            <label class="settings-check span-2">
                                                <input type="checkbox" data-testid="use-for-expert" aria-describedby="subscription-expert-hint"
                                                    prop:checked=move || model_form.get().is_some_and(|f| f.use_for_expert)
                                                    on:change=move |ev| model_form.update(|f| if let Some(f)=f { f.use_for_expert = event_target_checked(&ev); }) />
                                                <span>{move || t(locale.get(), "settings.use_for_expert")}</span>
                                            </label>
                                            <span id="subscription-expert-hint" class="hint span-2">{move || t(locale.get(), "settings.expert_hint")}</span>
                                        </div>
                                        {move || model_form_msg.get().map(|(ok, text)| view! { <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div> })}
                                        <div class="row settings-footer">
                                            <button type="button" disabled=move || settings_busy.get() on:click=move |_| close_settings_subpage.call(())>{move || t(locale.get(), "settings.cancel")}</button>
                                            <button type="button" class="primary" data-testid="save-subscription-model" disabled=move || settings_busy.get() || model_form.get().is_none_or(|f| f.model.trim().is_empty()) on:click=move |ev| save_model_form.call(ev)>{move || t(locale.get(), "settings.save")}</button>
                                        </div>
                                    </div>
                                </div>
                            }.into_view()
                        } else if model_form_is_edit.get() {
                        view! {
                            <div class="settings-pane settings-pane-subpage">
                                <div class="conn-form model-form">
                                    <div class="settings-form-grid">
                                        <Show when=move || model_form.get().is_some_and(|f| !is_managed_subscription(&f.provider))>
                                        <label class="span-2">{move || t(locale.get(), "settings.api_url")}
                                            <input aria-describedby="model-api-url-hint" id="model-form-api-url"
                                                placeholder=move || t(locale.get(), "settings.api_url_ph")
                                                class:invalid=move || field_invalid("api_url")
                                                attr:aria-invalid=move || field_invalid("api_url").then_some("true")
                                                prop:value=move || model_form.get().map(|f| f.api_url.clone()).unwrap_or_default()
                                                on:input=move |ev| model_form.update(|o| if let Some(o)=o {
                                                    o.api_url = event_target_input(&ev).value();
                                                    clear_invalid(o, "api_url");
                                                    clear_endpoint_models(o);
                                                }) /></label>
                                        <span id="model-api-url-hint" class="hint span-2" data-testid="model-api-url-hint">
                                            {move || t(locale.get(), "settings.tip")}
                                        </span>
                                        </Show>
                                        {move || {
                                            let subscription = model_form.get().and_then(|form| match settings_provider_value(&form.provider) {
                                                "openai_chatgpt" => Some("chatgpt"),
                                                "openai_codex" => Some("codex"),
                                                "xai_oauth" => Some("xai"),
                                                _ => None,
                                            });
                                            if let Some(subscription) = subscription {
                                                let profile_id = model_form.get().and_then(|form| form.id).unwrap_or_default();
                                                let model = model_form.get().map(|form| form.model).unwrap_or_default();
                                                let label = model_form.get().map(|form| form.label).unwrap_or_default();
                                                view! {
                                                    <div class="span-2">
                                                        <p class="hint">{t(locale.get(), "subscriptions.connection")}</p>
                                                        <button type="button" data-testid="codex-relogin" on:click=move |_| {
                                                            open_codex_login.call((subscription.to_string(), profile_id.clone(), model.clone(), label.clone(), true));
                                                        }>{t(locale.get(), "codex.login.again")}</button>
                                                    </div>
                                                }.into_view()
                                            } else {
                                                view! {
                                                    <label class="span-2">{move || t(locale.get(), "settings.api_key")}
                                                        <input type="password" id="model-form-api-key" prop:value=move || model_form_key.get()
                                                            class:invalid=move || field_invalid("api_key")
                                                            attr:aria-invalid=move || field_invalid("api_key").then_some("true")
                                                            placeholder=move || {
                                                                let Some(id) = model_form.get().and_then(|f| f.id) else { return String::new(); };
                                                                if models.get().iter().any(|m| m.id == id && m.has_api_key) {
                                                                    t(locale.get(), "settings.stored_key").to_string()
                                                                } else {
                                                                    String::new()
                                                                }
                                                            }
                                                            autocomplete="new-password"
                                                            on:input=move |ev| {
                                                                model_form_key.set(event_target_input(&ev).value());
                                                                model_form.update(|o| if let Some(o)=o { clear_invalid(o, "api_key"); });
                                                            } /></label>
                                                    {move || local_gateway.get().then(|| view! {
                                                        <span class="hint span-2" data-testid="model-api-key-local-hint">{t(locale.get(), "settings.api_key_local_hint")}</span>
                                                    })}
                                                }.into_view()
                                            }
                                        }}
                                        <Show when=move || model_form.get().is_some_and(|f| !is_managed_subscription(&f.provider))>
                                        <label>{move || t(locale.get(), "settings.provider")}
                                            <select data-testid="settings-provider"
                                                on:change=move|ev| {
                                                    let p = dom_value(&ev);
                                                    model_form.update(|o| if let Some(o)=o {
                                                        o.provider = settings_provider_value(&p).into();
                                                        if is_gemini_provider(&o.provider) {
                                                            o.restore_chat_model = false;
                                                            o.supports_vision = false;
                                                            o.use_for_vision = false;
                                                            o.image_generation_capable = true;
                                                            o.use_for_image_generation = true;
                                                            o.use_for_video_generation = false;
                                                        }
                                                    });
                                                    apply_catalog_limits(model_form, model_catalog_limits);
                                                }
                                                >
                                                <option value="openai"
                                                    prop:selected=move || model_form.get().is_some_and(|f| settings_provider_value(&f.provider) == "openai")>
                                                    {move || t(locale.get(), "settings.provider.openai")}
                                                </option>
                                                <option value="openai_responses"
                                                    prop:selected=move || model_form.get().is_some_and(|f| settings_provider_value(&f.provider) == "openai_responses")>
                                                    {move || t(locale.get(), "settings.provider.openai_responses")}
                                                </option>
                                                <option value="anthropic"
                                                    prop:selected=move || model_form.get().is_some_and(|f| settings_provider_value(&f.provider) == "anthropic")>
                                                    {move || t(locale.get(), "settings.provider.anthropic")}
                                                </option>
                                                <option value="gemini"
                                                    prop:selected=move || model_form.get().is_some_and(|f| settings_provider_value(&f.provider) == "gemini")>
                                                    {move || t(locale.get(), "settings.provider.gemini")}
                                                </option>
                                            </select>
                                        </label>
                                        </Show>
                                        <div class="model-id-field">
                                        <label>{move || t(locale.get(), "settings.model")}
                                            <input prop:value=move || model_form.get().map(|f| f.model.clone()).unwrap_or_default()
                                                id="model-form-model" attr:list=move || has_model_suggestions.get().then_some("model-id-suggestions")
                                                class:invalid=move || field_invalid("model")
                                                attr:aria-invalid=move || field_invalid("model").then_some("true")
                                                placeholder=move || t(locale.get(), "settings.model_ph")
                                                on:input=move |ev| {
                                                    model_form.update(|o| if let Some(o)=o {
                                                        o.model = event_target_input(&ev).value();
                                                        clear_invalid(o, "model");
                                                        crate::app_support::sync_endpoint_facts(o);
                                                        o.image_generation_capable = is_gemini_provider(&o.provider);
                                                        if is_gemini_provider(&o.provider) || is_image_generation_model(&o.model) {
                                                            o.restore_chat_model = false;
                                                            o.supports_vision = false;
                                                            o.use_for_vision = false;
                                                            o.use_for_image_generation = true;
                                                            o.use_for_video_generation = false;
                                                        } else if is_video_generation_model(&o.model) {
                                                            o.restore_chat_model = false;
                                                            o.supports_vision = false;
                                                            o.use_for_vision = false;
                                                            o.use_for_image_generation = false;
                                                            o.use_for_video_generation = true;
                                                        }
                                                    });
                                                    apply_catalog_limits(model_form, model_catalog_limits);
                                                } /></label>
                                            <Show when=move || model_form.get().is_some_and(|f| !is_managed_subscription(&f.provider))>
                                                {fetch_models_button()}
                                            </Show>
                                        </div>
                                        <label>{move || t(locale.get(), "settings.label")}
                                            <input prop:value=move || model_form.get().map(|f| f.label.clone()).unwrap_or_default()
                                                placeholder=move || t(locale.get(), "settings.label_ph")
                                                on:input=move |ev| model_form.update(|o| if let Some(o)=o { o.label = event_target_input(&ev).value(); }) /></label>
                                        {model_id_suggestions()}
                                    </div>
                                    <details class="model-advanced-section" data-testid="model-advanced-section">
                                    <summary>
                                        <span class="model-advanced-title">{move || t(locale.get(), "models.advanced")}</span>
                                        <span class="hint">{move || t(locale.get(), "models.advanced_hint")}</span>
                                    </summary>
                                    <div class="settings-form-grid">
                                        <Show when=move || model_form.get().is_some_and(|f| !is_managed_subscription(&f.provider))><label class="span-2">{move || t(locale.get(), "settings.endpoint_suffix")}
                                            <input data-testid="model-endpoint-suffix" id="model-form-endpoint-suffix"
                                                class:invalid=move || field_invalid("endpoint_suffix")
                                                attr:aria-invalid=move || field_invalid("endpoint_suffix").then_some("true")
                                                prop:value=move || model_form.get().map(|f| f.endpoint_suffix.clone()).unwrap_or_default()
                                                placeholder=move || t(locale.get(), "settings.endpoint_suffix_ph")
                                                on:input=move |ev| model_form.update(|o| if let Some(o)=o {
                                                    o.endpoint_suffix = event_target_input(&ev).value();
                                                    clear_invalid(o, "endpoint_suffix");
                                                }) /></label></Show>
                                        {move || {
                                            let (image, video) = model_form_media_kind.get();
                                            if video {
                                                view! {
                                                    <label>{move || t(locale.get(), "settings.video_duration")}
                                                        <input type="number" min="1" max="15" step="1" data-testid="video-duration"
                                                            on:input=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                let secs = dom_value(&ev).parse::<u32>().unwrap_or(5).clamp(1, 15);
                                                                o.video_duration_secs = Some(secs);
                                                            })
                                                            prop:value=move || model_form.get()
                                                                .and_then(|f| f.video_duration_secs)
                                                                .map(|d| d.to_string())
                                                                .unwrap_or_else(|| "5".into()) />
                                                    </label>
                                                    <label>{move || t(locale.get(), "settings.video_aspect_ratio")}
                                                        <select data-testid="video-aspect-ratio"
                                                            on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                o.video_aspect_ratio = Some(dom_value(&ev));
                                                            })>
                                                            {VIDEO_ASPECT_RATIOS.iter().map(|value| {
                                                                let selected = model_form.get().is_some_and(|f| {
                                                                    f.video_aspect_ratio.as_deref() == Some(*value)
                                                                        || (f.video_aspect_ratio.is_none() && *value == "16:9")
                                                                });
                                                                view! { <option value=*value selected=selected>{*value}</option> }
                                                            }).collect_view()}
                                                        </select>
                                                    </label>
                                                    <label>{move || t(locale.get(), "settings.video_resolution")}
                                                        <select data-testid="video-resolution"
                                                            on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                o.video_resolution = Some(dom_value(&ev));
                                                            })>
                                                            {VIDEO_RESOLUTIONS.iter().map(|value| {
                                                                let selected = model_form.get().is_some_and(|f| {
                                                                    f.video_resolution.as_deref() == Some(*value)
                                                                        || (f.video_resolution.is_none() && *value == "720p")
                                                                });
                                                                view! { <option value=*value selected=selected>{*value}</option> }
                                                            }).collect_view()}
                                                        </select>
                                                    </label>
                                                    <span class="hint span-2">{move || t(locale.get(), "settings.video_defaults_hint")}</span>
                                                    <label class="settings-check span-2">
                                                        <input type="checkbox" data-testid="use-for-video-generation"
                                                            prop:checked=move || model_form.get().map(|f| f.use_for_video_generation).unwrap_or(false)
                                                            on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                o.use_for_video_generation = event_target_checked(&ev);
                                                                if o.use_for_video_generation {
                                                                    o.use_for_image_generation = false;
                                                                }
                                                            }) />
                                                        <span>{move || t(locale.get(), "settings.use_for_video_generation")}</span>
                                                    </label>
                                                    <span class="hint span-2">{move || t(locale.get(), "settings.video_generation_hint")}</span>
                                                }.into_view()
                                            } else if image {
                                                view! {
                                                    {move || {
                                                        let grok = model_form.get().is_some_and(|f| is_grok_imagine_model(&f.model));
                                                        let gemini = !grok && model_form.get().is_some_and(|f| {
                                                            is_gemini_provider(&f.provider) || is_gemini_image_model(&f.model)
                                                        });
                                                        if grok {
                                                            view! {
                                                                <label>{move || t(locale.get(), "settings.image_aspect_ratio")}
                                                                    <select data-testid="image-aspect-ratio"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_aspect_ratio = dom_value(&ev);
                                                                        })>
                                                                        {GROK_IMAGE_ASPECT_RATIOS.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_aspect_ratio == *value
                                                                                    || (f.image_aspect_ratio.is_empty() && *value == "auto")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                                <label>{move || t(locale.get(), "settings.image_resolution")}
                                                                    <select data-testid="image-resolution"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_resolution = dom_value(&ev);
                                                                        })>
                                                                        {GROK_IMAGE_RESOLUTIONS.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_resolution == *value
                                                                                    || (f.image_resolution.is_empty() && *value == "1k")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                                <label>{move || t(locale.get(), "settings.image_quality")}
                                                                    <select data-testid="image-quality"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_quality = dom_value(&ev);
                                                                        })>
                                                                        {GROK_IMAGE_QUALITIES.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_quality == *value
                                                                                    || (f.image_quality.is_empty() && *value == "medium")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                            }.into_view()
                                                        } else if gemini {
                                                            view! {
                                                                <label>{move || t(locale.get(), "settings.image_aspect_ratio")}
                                                                    <select data-testid="image-aspect-ratio"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_aspect_ratio = dom_value(&ev);
                                                                        })>
                                                                        {GEMINI_IMAGE_ASPECT_RATIOS.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_aspect_ratio == *value
                                                                                    || (f.image_aspect_ratio.is_empty() && *value == "auto")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                                <label>{move || t(locale.get(), "settings.image_resolution")}
                                                                    <select data-testid="image-resolution"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_resolution = dom_value(&ev);
                                                                        })>
                                                                        {GEMINI_IMAGE_RESOLUTIONS.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_resolution.eq_ignore_ascii_case(value)
                                                                                    || (f.image_resolution.is_empty() && *value == "auto")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                            }.into_view()
                                                        } else {
                                                            view! {
                                                                <label>{move || t(locale.get(), "settings.image_size")}
                                                                    <select data-testid="image-size"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_size = dom_value(&ev);
                                                                        })>
                                                                        {OPENAI_IMAGE_SIZES.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_size == *value
                                                                                    || (f.image_size.is_empty() && *value == "auto")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                                <label>{move || t(locale.get(), "settings.image_quality")}
                                                                    <select data-testid="image-quality"
                                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                            o.image_quality = dom_value(&ev);
                                                                        })>
                                                                        {OPENAI_IMAGE_QUALITIES.iter().map(|value| {
                                                                            let selected = model_form.get().is_some_and(|f| {
                                                                                f.image_quality == *value
                                                                                    || (f.image_quality.is_empty() && *value == "auto")
                                                                            });
                                                                            view! { <option value=*value selected=selected>{*value}</option> }
                                                                        }).collect_view()}
                                                                    </select>
                                                                </label>
                                                            }.into_view()
                                                        }
                                                    }}
                                                    <span class="hint span-2">{move || t(locale.get(), "settings.image_defaults_hint")}</span>
                                                    <div class="span-2">
                                                        <p class="hint" data-testid="image-role-hint">{move || t(locale.get(), "settings.image_role_hint")}</p>
                                                        <Show when=move || model_form.get().is_some_and(|f| !is_gemini_provider(&f.provider) && !is_image_generation_model(&f.model) && !is_video_generation_model(&f.model))>
                                                            <button type="button" data-testid="restore-chat-model" disabled=move || settings_busy.get()
                                                                on:click=move |_| {
                                                                    model_form.update(|form| if let Some(form) = form {
                                                                        form.image_generation_capable = false;
                                                                        form.use_for_image_generation = false;
                                                                        form.use_for_video_generation = false;
                                                                        form.restore_chat_model = true;
                                                                    });
                                                                    apply_catalog_limits(model_form, model_catalog_limits);
                                                                }>{move || t(locale.get(), "settings.restore_chat_model")}</button>
                                                        </Show>
                                                    </div>
                                                    <label class="settings-check span-2">
                                                        <input type="checkbox" data-testid="use-for-image-generation"
                                                            prop:checked=move || model_form.get().map(|f| f.use_for_image_generation).unwrap_or(false)
                                                            on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                                o.use_for_image_generation = event_target_checked(&ev);
                                                                if o.use_for_image_generation {
                                                                    o.image_generation_capable = true;
                                                                    o.restore_chat_model = false;
                                                                    o.use_for_vision = false;
                                                                    o.supports_vision = false;
                                                                    o.use_for_video_generation = false;
                                                                }
                                                            }) />
                                                        <span>{move || t(locale.get(), "settings.use_for_image_generation")}</span>
                                                    </label>
                                                    <span class="hint span-2">{move || t(locale.get(), "settings.image_generation_hint")}</span>
                                                }.into_view()
                                            } else {
                                                view! {
                                        <label>{move || t(locale.get(), "settings.max_tokens")}
                                            <input type="number" min="16" step="1"
                                                attr:max=move || model_catalog_limits.get().map(|d| d.max_tokens.to_string())
                                                on:input=move|ev| model_form.update(|o| if let Some(o)=o {
                                                    o.max_tokens = dom_value(&ev).parse().unwrap_or(0);
                                                    o.max_tokens_edited = true;
                                                })
                                                prop:value=move || model_form.get().map(|f| f.max_tokens.to_string()).unwrap_or_else(|| "8192".into()) />
                                        </label>
                                        <label>{move || t(locale.get(), "settings.context_window")}
                                            <input type="number" min="4096" step="1024"
                                                attr:max=move || model_catalog_limits.get().map(|d| d.context_window.to_string())
                                                on:input=move|ev| model_form.update(|o| if let Some(o)=o {
                                                    o.context_window = dom_value(&ev).parse().unwrap_or(0);
                                                    o.context_window_edited = true;
                                                })
                                                prop:value=move || model_form.get().map(|f| f.context_window.to_string()).unwrap_or_else(|| "128000".into()) />
                                        </label>
                                        {move || model_catalog_limits.get().map(|d| view! {
                                            <span class="hint" data-testid="model-catalog-limits-hint">
                                                {tf(locale.get(), "settings.catalog_limits_hint", &[
                                                    ("context", &d.context_window.to_string()),
                                                    ("output", &d.max_tokens.to_string()),
                                                ])}
                                            </span>
                                        })}
                                        <div class="model-reasoning-field">
                                        <label>{move || t(locale.get(), "settings.reasoning_effort")}
                                            {move || {
                                                let form = model_form.get();
                                                let current = form.as_ref().map(|f| f.reasoning_effort.clone()).unwrap_or_default();
                                                let values = crate::app_support::selectable_efforts(
                                                    form_efforts.get().map(|(_, values)| values).unwrap_or_default(),
                                                    form_thinking_off.get(),
                                                );
                                                let unverified = !current.is_empty() && !values.contains(&current);
                                                let loc = locale.get();
                                                let thinking_off = form_thinking_off.get();
                                                view! {
                                                    <select aria-describedby="model-reasoning-hint"
                                                        on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                            let v = dom_value(&ev);
                                                            o.reasoning_effort = if v == "default" { String::new() } else { v };
                                                        })
                                                        >
                                                        <option value="default" selected=current.is_empty()>
                                                            {t(loc, "settings.reasoning_effort.default")}
                                                        </option>
                                                        {unverified.then(|| view! { <option value=current.clone() selected=true disabled=true>{format!("{} ({})", current, t(loc, "composer.effort.unverified"))}</option> })}
                                                        {values.into_iter().map(|v| {
                                                            let sel = v == current;
                                                            view! { <option value=v.clone() selected=sel>{crate::effort_option_label(loc, &v, thinking_off)}</option> }
                                                        }).collect_view()}
                                                    </select>
                                                }
                                            }}
                                        </label>
                                        // Hint lives OUTSIDE the <label> on purpose: its text mentions
                                        // "model", and nesting it would fold that into the <select>'s
                                        // accessible name, so getByLabel("Model") would match it (#e2e).
                                        <span id="model-reasoning-hint" class="hint effort-hint">{move || {
                                            let loc = locale.get();
                                            let reported = form_efforts.get();
                                            let deepseek = form_thinking_off.get();
                                            let has_reported = reported.as_ref().is_some_and(|(_, list)| !list.is_empty());
                                            let reported_hint = match reported {
                                                Some((true, list)) if list.is_empty() => t(loc, "settings.reasoning_effort.unsupported_hint").to_string(),
                                                Some((catalog, list)) if !list.is_empty() => tf(loc, if catalog { "settings.reasoning_effort.known_hint" } else { "settings.reasoning_effort.endpoint_hint" }, &[("list", &list.iter().map(|v| crate::effort_option_label(loc, v, deepseek)).collect::<Vec<_>>().join(" / "))]),
                                                _ => t(loc, "settings.reasoning_effort.unknown_hint").to_string(),
                                            };
                                            if !deepseek {
                                                return reported_hint;
                                            }
                                            // With nothing reported, the "only Default" / "unsupported"
                                            // hints would contradict the thinking-off option.
                                            let thinking_off = t(loc, "settings.reasoning_effort.thinking_off_hint");
                                            if has_reported { format!("{reported_hint} {thinking_off}") } else { thinking_off }
                                        }}</span>
                                        </div>
                                        {move || {
                                            let form = model_form.get();
                                            let provider = form.as_ref().map(|f| settings_provider_value(&f.provider)).unwrap_or_default();
                                            matches!(provider, "openai" | "openai_responses" | "openai_codex").then(|| {
                                                let current = form.as_ref().map(|f| f.service_tier.clone()).unwrap_or_default();
                                                let loc = locale.get();
                                                let fast_selected = matches!(current.as_str(), "priority" | "fast");
                                                view! {
                                                    <div class="fast-setting span-2" class:enabled=fast_selected
                                                        data-testid="service-tier-toggle-row">
                                                        <span class="fast-setting-icon">{compose_icon("bolt")}</span>
                                                        <span class="fast-setting-copy">
                                                            <strong>{t(loc, "settings.service_tier")}</strong>
                                                            <small>{t(loc, if fast_selected {
                                                                "settings.service_tier.fast"
                                                            } else {
                                                                "settings.service_tier.default"
                                                            })}</small>
                                                        </span>
                                                        <label class="toggle fast-setting-toggle">
                                                            <input type="checkbox" data-testid="service-tier-toggle"
                                                                aria-label=t(loc, "settings.service_tier")
                                                                prop:checked=fast_selected
                                                                on:change=move |ev| model_form.update(|o| if let Some(o)=o {
                                                                    o.service_tier = if event_target_checked(&ev) {
                                                                        "priority".into()
                                                                    } else {
                                                                        String::new()
                                                                    };
                                                                }) />
                                                            <span class="toggle-track" aria-hidden="true"></span>
                                                        </label>
                                                    </div>
                                                    <span class="hint span-2">{t(loc, "settings.service_tier.hint")}</span>
                                                }
                                            })
                                        }}
                                        <div class="span-2 settings-form-grid model-capabilities">
                                            <Show when=move || model_form.get().is_some_and(|f| !f.is_image_model() && !is_video_generation_model(&f.model) && !f.use_for_video_generation)>
                                            <div class="model-capability span-2">
                                                <label class="settings-check">
                                                    <input type="checkbox" data-testid="use-for-expert" aria-describedby="model-expert-hint"
                                                        prop:checked=move || model_form.get().is_some_and(|f| f.use_for_expert)
                                                        on:change=move |ev| model_form.update(|f| if let Some(f)=f { f.use_for_expert = event_target_checked(&ev); }) />
                                                    <span>{move || t(locale.get(), "settings.use_for_expert")}</span>
                                                </label>
                                                <span id="model-expert-hint" class="hint">{move || t(locale.get(), "settings.expert_hint")}</span>
                                            </div>
                                            </Show>
                                            <div class="model-capability span-2" role="group" aria-describedby="model-vision-hint">
                                            <div class="model-capability-checks">
                                            <label class="settings-check">
                                                <input type="checkbox"
                                                    prop:checked=move || model_form.get().map(|f| f.supports_vision).unwrap_or(false)
                                                    on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                        o.supports_vision = event_target_checked(&ev);
                                                        if !o.supports_vision {
                                                            o.use_for_vision = false;
                                                        }
                                                    }) />
                                                <span>{move || t(locale.get(), "settings.supports_vision")}</span>
                                            </label>
                                            <label class="settings-check">
                                                <input type="checkbox"
                                                    prop:checked=move || model_form.get().map(|f| f.use_for_vision).unwrap_or(false)
                                                    on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                        o.use_for_vision = event_target_checked(&ev);
                                                        if o.use_for_vision {
                                                            o.supports_vision = true;
                                                        }
                                                    }) />
                                                <span>{move || t(locale.get(), "settings.use_for_vision")}</span>
                                            </label>
                                            </div>
                                            <span id="model-vision-hint" class="hint">{move || t(locale.get(), "settings.vision_hint")}</span>
                                            </div>
                                            <Show when=move || model_form.get().is_some_and(|f| !is_managed_subscription(&f.provider))>
                                            <div class="model-capability">
                                            <label class="settings-check span-2">
                                                <input type="checkbox" data-testid="use-for-image-generation" aria-describedby="model-image-generation-hint"
                                                    prop:checked=move || model_form.get().map(|f| f.use_for_image_generation).unwrap_or(false)
                                                    on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                        o.use_for_image_generation = event_target_checked(&ev);
                                                        if o.use_for_image_generation {
                                                            o.image_generation_capable = true;
                                                            o.restore_chat_model = false;
                                                            o.use_for_vision = false;
                                                            o.supports_vision = false;
                                                            o.use_for_video_generation = false;
                                                        }
                                                    }) />
                                                <span>{move || t(locale.get(), "settings.use_for_image_generation")}</span>
                                            </label>
                                            <span id="model-image-generation-hint" class="hint">{move || t(locale.get(), "settings.image_generation_hint")}</span>
                                            </div>
                                            <div class="model-capability">
                                            <label class="settings-check span-2">
                                                <input type="checkbox" data-testid="use-for-video-generation" aria-describedby="model-video-generation-hint"
                                                    prop:checked=move || model_form.get().map(|f| f.use_for_video_generation).unwrap_or(false)
                                                    on:change=move|ev| model_form.update(|o| if let Some(o)=o {
                                                        o.use_for_video_generation = event_target_checked(&ev);
                                                        if o.use_for_video_generation {
                                                            o.use_for_image_generation = false;
                                                        }
                                                    }) />
                                                <span>{move || t(locale.get(), "settings.use_for_video_generation")}</span>
                                            </label>
                                            <span id="model-video-generation-hint" class="hint">{move || t(locale.get(), "settings.video_generation_hint")}</span>
                                            </div>
                                            </Show>
                                        </div>
                                                }.into_view()
                                            }
                                        }}
                                    </div>
                                    <Show when=move || model_form.get().is_some_and(|f| !is_managed_subscription(&f.provider))>{model_proxy_route(model_form, models)}{model_advanced_options(locale, model_form)}</Show>
                                    </details>
                                    <Show when=move || model_form.get().is_some_and(|f| f.restore_chat_model)>
                                        <p class="hint" data-testid="restore-chat-hint">{move || t(locale.get(), "settings.restore_chat_hint")}</p>
                                    </Show>
                                    {move || model_form_msg.get().map(|(ok, text)| view! {
                                        <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                                    })}
                                    <div class="row settings-footer">
                                            <button type="button" disabled=move || settings_busy.get() on:click=move |ev| validate_model_form.call(ev)>{move || t(locale.get(), "settings.validate")}</button>
                                        <button type="button" disabled=move || settings_busy.get() on:click=move |_| close_settings_subpage.call(())>{move || t(locale.get(), "settings.cancel")}</button>
                                            <button type="button" class="primary" disabled=move || settings_busy.get() on:click=move |ev| save_model_form.call(ev)>{move || t(locale.get(), "settings.save")}</button>
                                    </div>
                                </div>
                            </div>
                        }.into_view()
                        } else {
                        view! {
                            <div class="settings-pane settings-pane-subpage" data-testid="provider-add-form">
                                <div class="conn-form model-form">
                                    <p class="hint" data-testid="provider-byok-hint">{move || t(locale.get(), "models.byok_hint")}</p>
                                    <div class="settings-form-grid">
                                        <label class="span-2">{move || t(locale.get(), "settings.api_url")}
                                            <input aria-describedby="model-api-url-hint" data-testid="provider-api-url" id="model-form-api-url"
                                                placeholder=move || t(locale.get(), "settings.api_url_ph")
                                                class:invalid=move || field_invalid("api_url")
                                                attr:aria-invalid=move || field_invalid("api_url").then_some("true")
                                                prop:value=move || model_form.get().map(|f| f.api_url.clone()).unwrap_or_default()
                                                on:input=move |ev| {
                                                    let url = event_target_input(&ev).value();
                                                    model_form.update(|o| if let Some(o)=o {
                                                        if provider_entries_are_pristine(o) {
                                                            apply_base_url_suggestions(o, &url);
                                                        } else {
                                                            o.api_url = url;
                                                        }
                                                        clear_invalid(o, "api_url");
                                                        clear_endpoint_models(o);
                                                    });
                                                } /></label>
                                        <span id="model-api-url-hint" class="hint span-2" data-testid="model-api-url-hint">
                                            {move || t(locale.get(), "settings.tip")}
                                        </span>
                                        <label class="span-2">{move || t(locale.get(), "settings.api_key")}
                                            <input type="password" id="model-form-api-key" data-testid="provider-api-key"
                                                class:invalid=move || field_invalid("api_key")
                                                attr:aria-invalid=move || field_invalid("api_key").then_some("true")
                                                prop:value=move || model_form_key.get()
                                                placeholder=move || {
                                                    let url = model_form.get().map(|f| f.api_url).unwrap_or_default();
                                                    if endpoint_has_stored_key(&models.get(), &url) {
                                                        tf(locale.get(), "models.reuse_key", &[("host", &endpoint_host(&url))])
                                                    } else {
                                                        String::new()
                                                    }
                                                }
                                                autocomplete="new-password"
                                                on:input=move |ev| {
                                                    model_form_key.set(event_target_input(&ev).value());
                                                    model_form.update(|o| if let Some(o)=o { clear_invalid(o, "api_key"); });
                                                } /></label>
                                        {move || local_gateway.get().then(|| view! {
                                            <span class="hint span-2" data-testid="model-api-key-local-hint">{t(locale.get(), "settings.api_key_local_hint")}</span>
                                        })}
                                        {move || {
                                            let url = model_form.get().map(|f| f.api_url).unwrap_or_default();
                                            endpoint_has_stored_key(&models.get(), &url).then(|| view! {
                                                <span class="hint span-2" data-testid="provider-separate-key-hint">
                                                    {t(locale.get(), "models.separate_key_hint")}
                                                </span>
                                            })
                                        }}
                                    </div>
                                    <div class="provider-models" data-testid="provider-models">
                                        <p class="hint" id="provider-expert-hint">{move || t(locale.get(), "settings.expert_hint")}</p>
                                        <div class="provider-models-head">
                                            <div class="provider-models-title">
                                                <strong>{move || t(locale.get(), "models.entries")}</strong>
                                                <span class="hint">{move || t(locale.get(), "models.entries_hint")}</span>
                                            </div>
                                            {fetch_models_button()}
                                        </div>
                                        <div class="settings-form-grid">{model_id_suggestions()}</div>
                                        <For
                                            each=move || model_form.get().map(|f| f.entries).unwrap_or_default()
                                            key=|entry| entry.row_id
                                            let:entry
                                        >
                                            {
                                                let row_id = entry.row_id;
                                                view! {
                                                    <div class="provider-model-row" data-testid="provider-model-row">
                                                        <div class="provider-model-row-head">
                                                            <label class="provider-model-protocol">{move || t(locale.get(), "settings.provider")}
                                                                <select data-testid="provider-model-protocol"
                                                                    on:change=move |ev| {
                                                                        let value = dom_value(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.provider = settings_provider_value(&value).into();
                                                                                if is_gemini_provider(&e.provider) {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                    e.use_for_image_generation = true;
                                                                                    e.use_for_video_generation = false;
                                                                                }
                                                                            }
                                                                        });
                                                                    }>
                                                                    <option value="openai"
                                                                        prop:selected=move || model_form.get()
                                                                            .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                            .is_some_and(|e| settings_provider_value(&e.provider) == "openai")>
                                                                        {move || t(locale.get(), "settings.provider.openai")}
                                                                    </option>
                                                                    <option value="openai_responses"
                                                                        prop:selected=move || model_form.get()
                                                                            .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                            .is_some_and(|e| settings_provider_value(&e.provider) == "openai_responses")>
                                                                        {move || t(locale.get(), "settings.provider.openai_responses")}
                                                                    </option>
                                                                    <option value="anthropic"
                                                                        prop:selected=move || model_form.get()
                                                                            .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                            .is_some_and(|e| settings_provider_value(&e.provider) == "anthropic")>
                                                                        {move || t(locale.get(), "settings.provider.anthropic")}
                                                                    </option>
                                                                    <option value="gemini"
                                                                        prop:selected=move || model_form.get()
                                                                            .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                            .is_some_and(|e| settings_provider_value(&e.provider) == "gemini")>
                                                                        {move || t(locale.get(), "settings.provider.gemini")}
                                                                    </option>
                                                                </select>
                                                            </label>
                                                            <label class="provider-model-id">{move || t(locale.get(), "settings.model")}
                                                                <input data-testid="provider-model-id" attr:list=move || has_model_suggestions.get().then_some("model-id-suggestions")
                                                                    attr:id=move || model_form.with(|f| f.as_ref().and_then(|f| f.entries.first().map(|e| e.row_id)))
                                                                        .filter(|first| *first == row_id)
                                                                        .map(|_| "model-form-model")
                                                                    class:invalid=move || field_invalid("model")
                                                                    attr:aria-invalid=move || field_invalid("model").then_some("true")
                                                                    prop:value=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.model)
                                                                        .unwrap_or_default()
                                                                    placeholder=move || t(locale.get(), "settings.model_ph")
                                                                    on:input=move |ev| {
                                                                        let value = event_target_input(&ev).value();
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            clear_invalid(o, "model");
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.model = value;
                                                                                if is_image_generation_model(&e.model) {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                    e.use_for_image_generation = true;
                                                                                    e.use_for_video_generation = false;
                                                                                } else if is_video_generation_model(&e.model) {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                    e.use_for_image_generation = false;
                                                                                    e.use_for_video_generation = true;
                                                                                }
                                                                            }
                                                                        });
                                                                    } /></label>
                                                            <label class="provider-model-label">{move || t(locale.get(), "settings.label")}
                                                                <input data-testid="provider-model-label"
                                                                    prop:value=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.label)
                                                                        .unwrap_or_default()
                                                                    placeholder=move || t(locale.get(), "settings.label_ph")
                                                                    on:input=move |ev| {
                                                                        let value = event_target_input(&ev).value();
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.label = value;
                                                                            }
                                                                        });
                                                                    } /></label>
                                                            <label class="provider-model-endpoint">{move || t(locale.get(), "settings.endpoint_suffix")}
                                                                <input data-testid="provider-endpoint-suffix"
                                                                    id=format!("provider-endpoint-suffix-{row_id}")
                                                                    class:invalid=move || field_invalid(&format!("endpoint_suffix:{row_id}"))
                                                                    attr:aria-invalid=move || field_invalid(&format!("endpoint_suffix:{row_id}")).then_some("true")
                                                                    prop:value=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.endpoint_suffix)
                                                                        .unwrap_or_default()
                                                                    placeholder=move || t(locale.get(), "settings.endpoint_suffix_ph")
                                                                    on:input=move |ev| {
                                                                        let value = event_target_input(&ev).value();
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            clear_invalid(o, &format!("endpoint_suffix:{row_id}"));
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.endpoint_suffix = value;
                                                                            }
                                                                        });
                                                                    } /></label>
                                                            <button type="button" class="settings-list-remove" data-testid="provider-remove-model"
                                                                title=move || t(locale.get(), "models.remove_entry")
                                                                disabled=move || model_form.get().is_some_and(|f| f.entries.len() < 2)
                                                                on:click=move |_| {
                                                                    model_form.update(|o| if let Some(o)=o {
                                                                        if o.entries.len() > 1 {
                                                                            o.entries.retain(|e| e.row_id != row_id);
                                                                        }
                                                                    });
                                                                }>{compose_icon("close")}</button>
                                                        </div>
                                                        <div class="provider-model-roles">
                                                            {move || {
                                                                let image = model_form.get()
                                                                    .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                    .is_some_and(|e| e.is_image_model());
                                                                let video = !image && model_form.get()
                                                                    .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                    .is_some_and(|e| e.is_video_model());
                                                                if video {
                                                                    view! {
                                                            <label class="settings-check">
                                                                <input type="checkbox" data-testid="provider-use-for-video"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.use_for_video_generation)
                                                                        .unwrap_or(false)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.use_for_video_generation = checked;
                                                                                if checked {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                    e.use_for_image_generation = false;
                                                                                }
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.use_for_video_generation")}</span>
                                                            </label>
                                                                    }.into_view()
                                                                } else if image {
                                                                    view! {
                                                            <label class="settings-check">
                                                                <input type="checkbox" data-testid="provider-use-for-image"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.use_for_image_generation)
                                                                        .unwrap_or(false)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.use_for_image_generation = checked;
                                                                                if checked {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                }
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.use_for_image_generation")}</span>
                                                            </label>
                                                                    }.into_view()
                                                                } else {
                                                                    view! {
                                                            <label class="settings-check">
                                                                <input type="checkbox" data-testid="provider-use-for-expert" aria-describedby="provider-expert-hint"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .is_some_and(|e| e.use_for_expert)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|f| if let Some(f)=f {
                                                                            if let Some(e) = f.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.use_for_expert = checked;
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.use_for_expert")}</span>
                                                            </label>
                                                            <label class="settings-check">
                                                                <input type="checkbox"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.supports_vision)
                                                                        .unwrap_or(false)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.supports_vision = checked;
                                                                                if !checked {
                                                                                    e.use_for_vision = false;
                                                                                }
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.supports_vision")}</span>
                                                            </label>
                                                            <label class="settings-check">
                                                                <input type="checkbox"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.use_for_vision)
                                                                        .unwrap_or(false)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.use_for_vision = checked;
                                                                                if checked {
                                                                                    e.supports_vision = true;
                                                                                }
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.use_for_vision")}</span>
                                                            </label>
                                                            <label class="settings-check">
                                                                <input type="checkbox" data-testid="provider-use-for-image"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.use_for_image_generation)
                                                                        .unwrap_or(false)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.use_for_image_generation = checked;
                                                                                if checked {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                }
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.use_for_image_generation")}</span>
                                                            </label>
                                                            <label class="settings-check">
                                                                <input type="checkbox" data-testid="provider-use-for-video"
                                                                    prop:checked=move || model_form.get()
                                                                        .and_then(|f| f.entries.into_iter().find(|e| e.row_id == row_id))
                                                                        .map(|e| e.use_for_video_generation)
                                                                        .unwrap_or(false)
                                                                    on:change=move |ev| {
                                                                        let checked = event_target_checked(&ev);
                                                                        model_form.update(|o| if let Some(o)=o {
                                                                            if let Some(e) = o.entries.iter_mut().find(|e| e.row_id == row_id) {
                                                                                e.use_for_video_generation = checked;
                                                                                if checked {
                                                                                    e.supports_vision = false;
                                                                                    e.use_for_vision = false;
                                                                                    e.use_for_image_generation = false;
                                                                                }
                                                                            }
                                                                        });
                                                                    } />
                                                                <span>{move || t(locale.get(), "settings.use_for_video_generation")}</span>
                                                            </label>
                                                                    }.into_view()
                                                                }
                                                            }}
                                                        </div>
                                                    </div>
                                                }
                                            }
                                        </For>
                                        <button type="button" class="settings-add-btn" data-testid="provider-add-model"
                                            on:click=move |_| {
                                                model_form.update(|o| if let Some(o)=o {
                                                    o.entries.push(model_form_entry("openai", "", "", false));
                                                });
                                            }>
                                            {compose_icon("plus")}
                                            {move || t(locale.get(), "models.add_entry")}
                                        </button>
                                    </div>
                                    <details class="model-advanced-section" data-testid="model-advanced-section">
                                        <summary>
                                            <span class="model-advanced-title">{move || t(locale.get(), "models.advanced")}</span>
                                            <span class="hint">{move || t(locale.get(), "models.advanced_network_hint")}</span>
                                        </summary>
                                        {model_proxy_route(model_form, models)}
                                        {model_advanced_options(locale, model_form)}
                                    </details>
                                    {move || model_form_msg.get().map(|(ok, text)| view! {
                                        <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                                    })}
                                    <div class="row settings-footer">
                                        <button type="button" disabled=move || settings_busy.get() on:click=move |ev| validate_model_form.call(ev)>{move || t(locale.get(), "settings.validate")}</button>
                                        <button type="button" disabled=move || settings_busy.get() on:click=move |_| close_settings_subpage.call(())>{move || t(locale.get(), "settings.cancel")}</button>
                                        <button type="button" class="primary" data-testid="save-provider" disabled=move || settings_busy.get() on:click=move |ev| save_model_form.call(ev)>{move || t(locale.get(), "settings.save")}</button>
                                    </div>
                                </div>
                            </div>
                        }.into_view()
                        }
                    } else {
                        view! {
                        <div class="settings-pane settings-pane-list model-settings-pane">
                            <div class="settings-toolbar settings-toolbar-end model-category-toolbar">
                                <div class="settings-category-tabs" role="tablist" aria-label=move || t(locale.get(), "models.categories")>
                                    <button type="button" role="tab" class="settings-category-tab"
                                        class:active=move || !show_acp_agents.get() && !show_subscriptions.get() && !show_decision.get()
                                        aria-selected=move || (!show_acp_agents.get() && !show_subscriptions.get() && !show_decision.get()).to_string()
                                        data-testid="models-category-http"
                                        on:click=move |_| { show_acp_agents.set(false); show_subscriptions.set(false); show_decision.set(false); }>
                                        {move || {
                                            let n = models.get().iter().filter(|m| !is_subscription_provider(&m.provider)).count();
                                            format!("{} ({n})", t(locale.get(), "models.category.http"))
                                        }}
                                    </button>
                                    <button type="button" role="tab" class="settings-category-tab"
                                        class:active=move || show_acp_agents.get()
                                        aria-selected=move || show_acp_agents.get().to_string()
                                        data-testid="open-acp-agents-from-settings"
                                        on:click=move |_| { show_acp_agents.set(true); show_subscriptions.set(false); show_decision.set(false); }>
                                        {move || {
                                            let n = acp_agents.get().len();
                                            format!("{} ({n})", t(locale.get(), "models.acp_open"))
                                        }}
                                    </button>
                                    <button type="button" role="tab" class="settings-category-tab"
                                        class:active=move || show_subscriptions.get()
                                        aria-selected=move || show_subscriptions.get().to_string()
                                        data-testid="models-category-subscriptions"
                                        on:click=move |_| { show_acp_agents.set(false); show_subscriptions.set(true); show_decision.set(false); }>
                                        {move || t(locale.get(), "settings.nav.subscriptions")}
                                    </button>
                                    <button type="button" role="tab" class="settings-category-tab"
                                        class:active=move || show_decision.get()
                                        aria-selected=move || show_decision.get().to_string()
                                        data-testid="models-category-decision"
                                        on:click=move |_| { show_acp_agents.set(false); show_subscriptions.set(false); show_decision.set(true); }>
                                        {move || t(locale.get(), "models.category.decision")}
                                    </button>
                                </div>
                                <div class="settings-toolbar-actions" style:display=move || if show_subscriptions.get() || show_decision.get() { "none" } else { "" }>
                                    {move || if show_acp_agents.get() {
                                        view! {
                                            <button type="button" class="settings-add-btn" data-testid="add-acp-agent-settings" on:click=move |_| {
                                                show_acp_agents.set(true);
                                                acp_form.set(Some(new_acp_form()));
                                                acp_form_msg.set(None);
                                            }>{move || t(locale.get(), "models.add_acp")}</button>
                                        }.into_view()
                                    } else {
                                        view! {
                                            <button type="button" class="settings-add-btn" data-testid="add-provider" on:click=move |_| {
                                                show_acp_agents.set(false);
                                                let form = new_model_form();
                                                let reuse = endpoint_has_stored_key(&models.get(), &form.api_url);
                                                model_form.set(Some(form));
                                                model_form_key.set(String::new());
                                                model_form_msg.set(None);
                                                if !reuse {
                                                    focus_element_soon("model-form-api-key");
                                                }
                                            }>{move || t(locale.get(), "models.add")}</button>
                                        }.into_view()
                                    }}
                                </div>
                            </div>
                            {move || if show_decision.get() {
                                view! { <crate::decision_model_settings::DecisionModelSettingsView /> }.into_view()
                            } else if show_subscriptions.get() {
                                view! {
                                    <div class="subscription-settings" data-testid="subscriptions-page">
                                        <p class="hint">{move || t(locale.get(), "subscriptions.desc")}</p>
                                        {[ ("chatgpt", "ChatGPT", "subscriptions.chatgpt_signin", "openai_chatgpt"), ("codex", "ChatGPT Codex (legacy)", "subscriptions.chatgpt", "openai_codex"), ("xai", "SuperGrok", "subscriptions.xai", "xai_oauth") ].into_iter().map(|(provider, title, description, profile_provider)| {
                                            view! {
                                                <section class="subscription-account-card" data-testid=format!("subscription-account-{provider}")>
                                                    <div class="subscription-account-heading">
                                                        <div><h3>{title}</h3><p class="hint">{move || t(locale.get(), description)}</p></div>
                                                        <span class="subscription-status" role="status">{move || t(locale.get(), match subscription_status.get().get(provider) {
                                                            None => "subscriptions.loading", Some(Ok(true)) => "subscriptions.signed_in", Some(Ok(false)) => "subscriptions.signed_out", Some(Err(_)) => "subscriptions.status_error",
                                                        })}</span>
                                                    </div>
                                                    <div class="row subscription-account-actions">
                                                        <button type="button" data-testid=format!("add-{provider}-login") on:click=move |_| {
                                                            open_codex_login.call((provider.into(), String::new(), String::new(), String::new(), true));
                                                        }>{move || t(locale.get(), match (provider, subscription_status.get().get(provider) == Some(&Ok(true))) {
                                                            (_, false) => "codex.login.start",
                                                            ("codex", true) => "subscriptions.add_account",
                                                            _ => "subscriptions.manage",
                                                        })}</button>
                                                        {(provider == "codex").then(|| view! {
                                                            <button type="button" data-testid="import-codex-local" disabled=move || settings_busy.get()
                                                                title=move || t(locale.get(), "subscriptions.import_local_hint")
                                                                on:click=import_codex_local>
                                                                {move || t(locale.get(), "subscriptions.import_local")}
                                                            </button>
                                                        })}
                                                        <button type="button" class="primary" data-testid=format!("add-{provider}-model") disabled=move || subscription_status.get().get(provider) != Some(&Ok(true)) on:click=move |_| {
                                                            open_codex_login.call((provider.into(), String::new(), String::new(), String::new(), false));
                                                        }>{move || t(locale.get(), "subscriptions.add_model")}</button>
                                                    </div>
                                                    <SubscriptionRouteField provider=provider />
                                                    {(provider == "codex").then(|| codex_accounts_panel(locale, codex_accounts, codex_usage, codex_account_msg, settings_busy, delete_confirm, load_codex_usage))}
                                                    <div class="subscription-models">
                                                        <Show when=move || !models.get().iter().any(|m| settings_provider_value(&m.provider) == profile_provider)>
                                                            <p class="hint">{move || t(locale.get(), "subscriptions.empty")}</p>
                                                        </Show>
                                                        <For each=move || { models.get().into_iter().filter(|m| settings_provider_value(&m.provider) == profile_provider).collect::<Vec<_>>() } key=|m| (m.id.clone(), m.active, m.label.clone(), m.model.clone(), m.use_for_expert) let:m>
                                                            {let edit = m.clone(); let pick = m.id.clone(); let delete = m.clone(); view! {
                                                                <div class="subscription-model-row" data-testid="subscription-model">
                                                                    <button type="button" class="subscription-model-edit" on:click=move |_| {
                                                                        model_form.set(Some(profile_to_form(&edit)));
                                                                        model_form_key.set(String::new()); model_form_msg.set(None);
                                                                    }><strong>{m.label}</strong><span class="hint">{m.model}</span></button>
                                                                    {m.use_for_expert.then(|| view! { <span class="settings-cap-badge" data-testid="expert-role-badge">{move || t(locale.get(), "models.capability.expert")}</span> })}
                                                                    {if m.active { view! { <span class="settings-model-default">{move || t(locale.get(), "models.default")}</span> }.into_view() } else { view! {
                                                                        <button type="button" disabled=move || settings_busy.get() on:click=move |_| {
                                                                            let id = pick.clone(); settings_busy.set(true);
                                                                            spawn_local(async move {
                                                                                match invoke_checked("set_active_model", to_value(&serde_json::json!({"id": id})).unwrap()).await {
                                                                                    Ok(value) => if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<ModelProfile>>(value) { models.set(list); },
                                                                                    Err(error) => settings_message.set(Some((false, js_error_text(error)))),
                                                                                }
                                                                                settings_busy.set(false);
                                                                            });
                                                                        }>{move || t(locale.get(), "models.use")}</button>
                                                                    }.into_view()}}
                                                                    // The default model is removable too (remove_model falls back to another chat model); only the last chat model is not.
                                                                    {move || models.with(|list| list.iter().any(|o| o.id != delete.id && o.is_chat_model())).then(|| { let delete = delete.clone(); view! {
                                                                        <button type="button" data-testid="remove-subscription-model" title=move || t(locale.get(), "models.remove") on:click=move |_| {
                                                                            delete_confirm.set(Some(DeleteConfirm::Model { id: delete.id.clone(), label: delete.label.clone() }));
                                                                        }>{compose_icon("close")}</button>
                                                                    }})}
                                                                </div>
                                                            }}
                                                        </For>
                                                    </div>
                                                </section>
                                            }
                                        }).collect_view()}
                                    </div>
                                }.into_view()
                            } else if show_acp_agents.get() {
                                view! {
                                    <div class="acp-agents-pane" data-testid="acp-agents-settings">
                                        <p class="hint">{move || t(locale.get(), "models.acp_subpage_hint")}</p>
                                        {move || acp_form_msg.get().map(|(ok, text)| view! {
                                            <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                                        })}
                                        <div class="settings-list" data-testid="acp-agents-list">
                                            <For each=move || acp_agents.get() key=|agent| agent.id.clone() let:agent>
                                                {
                                                    let edit = agent.clone();
                                                    let id_for_test = agent.id.clone();
                                                    let id_for_delete = agent.id.clone();
                                                    let label_for_delete = agent.label.clone();
                                                    let is_active = active_acp_agent_id.get().as_deref() == Some(agent.id.as_str());
                                                    view! {
                                                        <div class="settings-list-row settings-list-row-link"
                                                            data-testid="acp-agent-row"
                                                            class:settings-list-row-active=is_active
                                                            on:click=move |_| {
                                                                acp_form.set(Some(edit.clone()));
                                                                acp_form_msg.set(None);
                                                            }>
                                                            <div class="settings-list-main">
                                                                <span class="settings-list-title">
                                                                    {agent.label.clone()}
                                                                    {is_active.then(|| view! { <span class="settings-active-mark" title=move || crate::i18n::tr(locale.get(), "a11y.active")>{crate::app_support::compose_icon("check")}</span> })}
                                                                </span>
                                                                <span class="settings-list-sub">{agent.command.clone()}</span>
                                                            </div>
                                                            <div class="settings-list-actions">
                                                                {is_active.then(|| view! {
                                                                    <span class="settings-active-mark" title=move || crate::i18n::tr(locale.get(), "a11y.active")>{crate::app_support::compose_icon("check")}</span>
                                                                })}
                                                                <button class="settings-list-use" type="button" data-testid="test-acp-agent"
                                                                    on:click=move |ev| {
                                                                        ev.stop_propagation();
                                                                        let id = id_for_test.clone();
                                                                        spawn_local(async move {
                                                                            settings_busy.set(true);
                                                                            let args = to_value(&serde_json::json!({ "id": id.clone() })).unwrap();
                                                                            match invoke_checked("test_acp_agent", args).await {
                                                                                Ok(value) => match serde_wasm_bindgen::from_value::<AcpAgentInfo>(value) {
                                                                                    Ok(info) => {
                                                                                        acp_infos.update(|infos| {
                                                                                            infos.insert(id, info);
                                                                                        });
                                                                                        acp_form_msg.set(None);
                                                                                    }
                                                                                    Err(error) => acp_form_msg.set(Some((false, error.to_string()))),
                                                                                },
                                                                                Err(error) => acp_form_msg.set(Some((false, js_error_text(error)))),
                                                                            }
                                                                            settings_busy.set(false);
                                                                        });
                                                                    }>{move || t(locale.get(), "models.acp_test")}</button>
                                                                <button class="settings-list-remove" type="button" title=move || t(locale.get(), "models.remove")
                                                                    on:click=move |ev| {
                                                                        ev.stop_propagation();
                                                                        delete_confirm.set(Some(DeleteConfirm::Acp {
                                                                            id: id_for_delete.clone(),
                                                                            label: label_for_delete.clone(),
                                                                        }));
                                                                    }>{compose_icon("close")}</button>
                                                                <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                                            </div>
                                                            {move || {
                                                                let id = agent.id.clone();
                                                                acp_infos.get().get(&id).cloned().map(|info| {
                                                                    // "Codex 1.1.2 · ACP v1": the agent's own version first, so the
                                                                    // protocol version is not mistaken for it (#200).
                                                                    let mut version_label = format!("ACP v{}", info.protocol_version);
                                                                    if let Some(implementation) = info.implementation.as_ref() {
                                                                        let name = implementation.get("title").and_then(serde_json::Value::as_str)
                                                                            .or_else(|| implementation.get("name").and_then(serde_json::Value::as_str));
                                                                        if let Some(name) = name {
                                                                            let version = implementation.get("version").and_then(serde_json::Value::as_str).unwrap_or("");
                                                                            version_label = if version.is_empty() {
                                                                                format!("{name} · {version_label}")
                                                                            } else {
                                                                                format!("{name} {version} · {version_label}")
                                                                            };
                                                                        }
                                                                    }
                                                                    let methods = info.auth_methods;
                                                                    view! {
                                                                        <div class="acp-agent-info" data-testid="acp-agent-info" on:click=|ev| ev.stop_propagation()>
                                                                            <span>{version_label}</span>
                                                                            {methods.into_iter().map(|method| {
                                                                                let id = id.clone();
                                                                                let method_id = method.id.clone();
                                                                                view! {
                                                                                    <button type="button" data-testid="authenticate-acp-agent" title=method.description.clone().unwrap_or_default()
                                                                                        disabled=move || settings_busy.get()
                                                                                        on:click=move |ev| {
                                                                                            ev.stop_propagation();
                                                                                            let id = id.clone();
                                                                                            let method_id = method_id.clone();
                                                                                            spawn_local(async move {
                                                                                                settings_busy.set(true);
                                                                                                let args = to_value(&serde_json::json!({ "id": id, "methodId": method_id })).unwrap();
                                                                                                match invoke_checked("authenticate_acp_agent", args).await {
                                                                                                    Ok(value) => match serde_wasm_bindgen::from_value::<Option<TerminalSessionSummary>>(value) {
                                                                                                        Ok(Some(session)) => {
                                                                                                            open_terminal_session.call(session);
                                                                                                            show_settings.set(false);
                                                                                                            show_toast(&t(locale.get_untracked(), "models.acp_auth_terminal_started"));
                                                                                                        }
                                                                                                        Ok(None) => acp_form_msg.set(Some((true, t(locale.get_untracked(), "models.acp_auth_ok").into()))),
                                                                                                        Err(error) => acp_form_msg.set(Some((false, error.to_string()))),
                                                                                                    },
                                                                                                    Err(error) => acp_form_msg.set(Some((false, js_error_text(error)))),
                                                                                                }
                                                                                                settings_busy.set(false);
                                                                                            });
                                                                                        }>{method.name.clone()}</button>
                                                                                }
                                                                            }).collect_view()}
                                                                        </div>
                                                                    }
                                                                })
                                                            }}
                                                        </div>
                                                    }
                                                }
                                            </For>
                                        </div>
                                        {move || acp_agents.get().is_empty().then(|| view! {
                                            <p class="model-empty-hint">{move || t(locale.get(), "models.empty_acp")}</p>
                                        })}
                                    </div>
                                }.into_view()
                            } else {
                                view! {
                                    // These profiles stay editable, but none of them runs
                                    // while Magpie is connected.
                                    {move || magpie_model.get().map(|magpie| view! {
                                        <div class="settings-callout settings-callout-info" role="note" data-testid="models-magpie-notice">
                                            <span class="settings-callout-icon" aria-hidden="true">{compose_icon("info")}</span>
                                            <div class="settings-callout-body">
                                                <p>{move || tf(locale.get(), "models.magpie_connected", &[("model", &magpie.label())])}</p>
                                                <p>{move || t(locale.get(), "models.magpie_disconnect")}</p>
                                                <div class="settings-callout-command">
                                                    <code data-testid="models-magpie-command">{MAGPIE_DISCONNECT_COMMAND}</code>
                                                    <button type="button" class="settings-callout-copy" data-testid="models-magpie-copy"
                                                        title=move || t(locale.get(), "models.magpie_copy")
                                                        aria-label=move || t(locale.get(), "models.magpie_copy")
                                                        on:click=move |_| crate::app_support::copy_text(MAGPIE_DISCONNECT_COMMAND.into())>
                                                        {compose_icon("copy")}
                                                    </button>
                                                </div>
                                            </div>
                                        </div>
                                    })}
                                    <p class="hint" data-testid="acp-models-list-hint">{move || t(locale.get(), "models.acp_hint")}</p>
                                    <div class="model-preset-row" data-testid="model-presets">
                                        <span class="model-preset-label">{move || t(locale.get(), "models.quick_add")}</span>
                                        {MODEL_PRESETS.iter().map(|&(label, api_url, _model)| view! {
                                            <button type="button" class="model-preset-btn"
                                                on:click=move |_| {
                                                    show_acp_agents.set(false);
                                                    let mut form = ModelForm {
                                                        provider: "openai".into(),
                                                        send_user_agent: true,
                                                        max_tokens: 8192,
                                                        context_window: 128_000,
                                                        ..Default::default()
                                                    };
                                                    apply_base_url_suggestions(&mut form, api_url);
                                                    let reuse = endpoint_has_stored_key(&models.get(), &form.api_url);
                                                    model_form.set(Some(form));
                                                    model_form_key.set(String::new());
                                                    model_form_msg.set(None);
                                                    if !reuse {
                                                        focus_element_soon("model-form-api-key");
                                                    }
                                                }>{label}</button>
                                        }).collect_view()}
                                    </div>
                                    <div class="settings-list">
                                        <For each=move || { models.get().into_iter().filter(|m| !is_subscription_provider(&m.provider)).collect::<Vec<_>>() } key=|m| (m.id.clone(), m.active, m.use_for_expert, m.label.clone(), m.model.clone(), m.api_url.clone()) let:m>
                                            {
                                                let pick_id = m.id.clone();
                                                let del_id = m.id.clone();
                                                let del_label = m.display_label();
                                                let edit = m.clone();
                                                let is_active = m.active;
                                                let is_chat_model = m.is_chat_model();
                                                let can_delete = models.get().iter().any(|other| {
                                                    other.id != m.id && other.is_chat_model()
                                                });
                                                // A placeholder with no model or address yet must not look
                                                // like a working default (fresh install).
                                                let unconfigured = m.is_unconfigured();
                                                let title = if unconfigured && m.display_label().is_empty() {
                                                    None
                                                } else {
                                                    Some(m.display_label())
                                                };
                                                let show_model = !m.model.trim().is_empty() && m.model.trim() != m.display_label();
                                                // Rows on different API addresses can share a model id.
                                                let host = endpoint_host(&m.api_url);
                                                let sub = match (show_model, host.is_empty()) {
                                                    (true, false) => Some(format!("{} · {host}", m.model.trim())),
                                                    (true, true) => Some(m.model.trim().to_string()),
                                                    (false, false) => Some(host.clone()),
                                                    (false, true) => None,
                                                };
                                                let drag_id = m.id.clone();
                                                let drag_cls = m.id.clone();
                                                let enter_id = m.id.clone();
                                                let drop_id = m.id.clone();
                                                let over_cls = m.id.clone();
                                                view! {
                                                    <div class="settings-list-row settings-list-row-link"
                                                        data-testid="model-profile-row"
                                                        class:settings-list-row-active=move || is_active && magpie_model.get().is_none()
                                                        class:settings-list-row-inactive=move || magpie_model.get().is_some()
                                                        class:settings-list-row-unconfigured=unconfigured
                                                        class:dragging=move || drag_model.get().as_deref() == Some(drag_cls.as_str())
                                                        class:model-drag-over=move || drop_model.get().as_deref() == Some(over_cls.as_str())
                                                        attr:draggable="true"
                                                        on:dragstart=move |ev: web_sys::DragEvent| {
                                                            start_session_drag(&ev, &drag_id);
                                                            drag_model.set(Some(drag_id.clone()));
                                                        }
                                                        on:dragend=move |_| {
                                                            drag_model.set(None);
                                                            drop_model.set(None);
                                                        }
                                                        on:dragover=move |ev: web_sys::DragEvent| allow_drop(&ev)
                                                        on:dragenter=move |ev: web_sys::DragEvent| {
                                                            allow_drop(&ev);
                                                            if drop_model.get().as_deref() != Some(enter_id.as_str()) {
                                                                drop_model.set(Some(enter_id.clone()));
                                                            }
                                                        }
                                                        on:drop=move |ev: web_sys::DragEvent| {
                                                            allow_drop(&ev);
                                                            let from = drag_session_id(&ev, drag_model.get());
                                                            drag_model.set(None);
                                                            drop_model.set(None);
                                                            let Some(from) = from.filter(|f| f != &drop_id) else { return };
                                                            let mut list = models.get_untracked();
                                                            let (Some(fi), Some(ti)) = (
                                                                list.iter().position(|x| x.id == from),
                                                                list.iter().position(|x| x.id == drop_id),
                                                            ) else { return };
                                                            let item = list.remove(fi);
                                                            // After removal the target shifts up by one when dragging
                                                            // downward; insert after it so the row lands where dropped.
                                                            let at = list.iter().position(|x| x.id == drop_id).unwrap()
                                                                + usize::from(fi < ti);
                                                            list.insert(at, item);
                                                            let ids: Vec<String> = list.iter().map(|x| x.id.clone()).collect();
                                                            models.set(list);
                                                            spawn_local(async move {
                                                                let arg = to_value(&serde_json::json!({ "ids": ids })).unwrap();
                                                                if let Ok(v) = invoke_checked("reorder_models", arg).await {
                                                                    if let Ok(l) = serde_wasm_bindgen::from_value::<Vec<ModelProfile>>(v) {
                                                                        models.set(l);
                                                                    }
                                                                }
                                                            });
                                                        }
                                                        on:click=move |_| {
                                                            let form = profile_to_form(&edit);
                                                            show_acp_agents.set(false);
                                                            model_form.set(Some(form));
                                                            apply_catalog_limits(model_form, model_catalog_limits);
                                                            model_form_key.set(String::new());
                                                            model_form_msg.set(None);
                                                        }>
                                                        <span class="settings-list-grip" aria-hidden="true" title=move || t(locale.get(), "models.reorder")>"\u{283F}"</span>
                                                        <div class="settings-list-main">
                                                            <span class="settings-list-title">
                                                                {match title.clone() {
                                                                    Some(title) => title.into_view(),
                                                                    None => view! { <span class="settings-list-untitled">{move || t(locale.get(), "models.untitled")}</span> }.into_view(),
                                                                }}
                                                                {m.use_for_vision.then(|| view! { <span class="settings-cap-badge">{move || t(locale.get(), "models.capability.vision")}</span> })}
                                                                {m.use_for_expert.then(|| view! { <span class="settings-cap-badge" data-testid="expert-role-badge">{move || t(locale.get(), "models.capability.expert")}</span> })}
                                                                {(m.image_generation_capable || m.use_for_image_generation || is_gemini_provider(&m.provider) || is_image_generation_model(&m.model)).then(|| view! {
                                                                    <span class="settings-cap-badge" data-testid="image-role-badge">{move || t(locale.get(), "models.capability.image_only")}</span>
                                                                })}
                                                                {m.use_for_image_generation.then(|| view! {
                                                                    <span class="settings-cap-badge">{move || t(locale.get(), "models.capability.image")}</span>
                                                                })}
                                                                {m.use_for_video_generation.then(|| view! {
                                                                    <span class="settings-cap-badge">{move || t(locale.get(), "models.capability.video")}</span>
                                                                })}
                                                            </span>
                                                            {if unconfigured {
                                                                view! {
                                                                    <span class="settings-list-sub" data-testid="model-not-configured-hint">{move || t(locale.get(), "models.not_configured_hint")}</span>
                                                                }.into_view()
                                                            } else {
                                                                sub.clone().map(|sub| view! {
                                                                    <span class="settings-list-sub" data-testid="model-profile-sub" title=m.api_url.clone()>{sub}</span>
                                                                }).into_view()
                                                            }}
                                                        </div>
                                                        <div class="settings-list-actions">
                                                            {unconfigured.then(|| view! {
                                                                <span class="settings-model-unconfigured" data-testid="model-not-configured">{compose_icon("circle-alert")}{move || t(locale.get(), "models.not_configured")}</span>
                                                            })}
                                                            {move || magpie_model.get().is_some().then(|| view! {
                                                                <span class="settings-model-inactive" data-testid="model-not-in-effect"
                                                                    title=move || t(locale.get(), "models.not_in_effect_hint")>{move || t(locale.get(), "models.not_in_effect")}</span>
                                                            })}
                                                            {move || (is_active && !unconfigured && magpie_model.get().is_none()).then(|| view! {
                                                                <span class="settings-model-default">{compose_icon("check")}{move || t(locale.get(), "models.default")}</span>
                                                            })}
                                                            {(can_delete && !is_active).then(|| { let id = del_id.clone(); view! {
                                                                <button class="settings-list-remove" type="button" title=move || t(locale.get(), "models.remove")
                                                                    on:click=move |ev| {
                                                                        ev.stop_propagation();
                                                                        delete_confirm.set(Some(DeleteConfirm::Model {
                                                                            id: id.clone(),
                                                                            label: del_label.clone(),
                                                                        }));
                                                                    }>{compose_icon("close")}</button>
                                                            }})}
                                                            {move || (!is_active && is_chat_model && magpie_model.get().is_none()).then(|| { let id = pick_id.clone(); view! {
                                                                <button class="settings-list-use" type="button"
                                                                    disabled=move || settings_busy.get()
                                                                    on:click=move |ev| {
                                                                        ev.stop_propagation();
                                                                        if settings_busy.get_untracked() { return; }
                                                                        settings_busy.set(true);
                                                                        settings_message.set(None);
                                                                        let id = id.clone();
                                                                        spawn_local(async move {
                                                                            let arg = to_value(&serde_json::json!({ "id": id })).unwrap();
                                                                            match invoke_checked("set_active_model", arg).await {
                                                                                Ok(v) => match serde_wasm_bindgen::from_value::<Vec<ModelProfile>>(v) {
                                                                                    Ok(list) => models.set(list),
                                                                                    Err(error) => settings_message.set(Some((false, error.to_string()))),
                                                                                },
                                                                                Err(error) => settings_message.set(Some((false, js_error_text(error)))),
                                                                            }
                                                                            settings_busy.set(false);
                                                                        });
                                                                    }>{move || t(locale.get(), "models.use")}</button>
                                                            }})}
                                                            <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                                        </div>
                                                    </div>
                                                }
                                            }
                                        </For>
                                    </div>
                                    {move || models.get().is_empty().then(|| view! {
                                        <p class="model-empty-hint">{move || t(locale.get(), "models.empty")}</p>
                                    })}
                                }.into_view()
                            }}
                            {move || settings_message.get().map(|(ok, text)| view! {
                                <div class="settings-status"
                                    class:ok=move || ok
                                    class:fail=move || !ok>{text}</div>
                            })}
                        </div>
                        }.into_view()
                    }
                })}
                {move || (settings_section.get() == "quick-actions").then(|| view! {
                    <div class="settings-pane settings-pane-list quick-actions-pane"
                        data-testid="quick-actions-settings">
                        <div class="quick-actions-hero">
                            <div>
                                <h3>{move || t(locale.get(), "quick_actions.title")}</h3>
                                <p>{move || t(locale.get(), "quick_actions.help")}</p>
                            </div>
                            <button type="button" class="settings-add-btn" data-testid="quick-action-new"
                                disabled=move || workflow_templates.get().is_empty()
                                on:click=move |_| {
                                    let workflow_template_id = workflow_templates
                                        .get_untracked()
                                        .first()
                                        .map(|template| template.id.clone())
                                        .unwrap_or_default();
                                    let sort_order = quick_actions
                                        .get_untracked()
                                        .iter()
                                        .map(|action| action.sort_order)
                                        .max()
                                        .unwrap_or(0)
                                        + 10;
                                    quick_action_form.set(Some(QuickAction {
                                        id: String::new(),
                                        name: String::new(),
                                        description: String::new(),
                                        icon: "sparkles".into(),
                                        context: "selection".into(),
                                        workflow_template_id,
                                        enabled: true,
                                        sort_order,
                                        builtin: false,
                                    }));
                                    quick_action_error.set(None);
                                }>
                                {move || format!("+ {}", t(locale.get(), "quick_actions.new"))}
                            </button>
                        </div>
                        {move || quick_action_form.get().map(|form| {
                            let builtin = form.builtin;
                            view! {
                                <div class="quick-action-form" data-testid="quick-action-form">
                                    <div class="settings-form-grid">
                                        <label>
                                            <span>{move || t(locale.get(), "quick_actions.name")}</span>
                                            <input type="text" data-testid="quick-action-name"
                                                prop:value=move || quick_action_form.get()
                                                    .map(|action| action.name)
                                                    .unwrap_or_default()
                                                on:input=move |event| quick_action_form.update(|action| {
                                                    if let Some(action) = action {
                                                        action.name = event_target_value(&event);
                                                    }
                                                }) />
                                        </label>
                                        <label>
                                            <span>{move || t(locale.get(), "quick_actions.workflow")}</span>
                                            <select data-testid="quick-action-workflow"
                                                disabled=builtin
                                                on:change=move |event| quick_action_form.update(|action| {
                                                    if let Some(action) = action {
                                                        action.workflow_template_id = dom_value(&event);
                                                    }
                                                })>
                                                <For each=move || workflow_templates.get()
                                                    key=|template| template.id.clone()
                                                    children=move |template| {
                                                        let id = template.id.clone();
                                                        view! {
                                                            <option value=template.id
                                                                prop:selected=move || quick_action_form.get()
                                                                    .is_some_and(|action| {
                                                                        action.workflow_template_id == id
                                                                    })>
                                                                {template.name}
                                                            </option>
                                                        }
                                                    }
                                                />
                                            </select>
                                        </label>
                                        <label class="span-2">
                                            <span>{move || t(locale.get(), "quick_actions.description")}</span>
                                            <input type="text" data-testid="quick-action-description"
                                                prop:value=move || quick_action_form.get()
                                                    .map(|action| action.description)
                                                    .unwrap_or_default()
                                                disabled=builtin
                                                on:input=move |event| quick_action_form.update(|action| {
                                                    if let Some(action) = action {
                                                        action.description = event_target_value(&event);
                                                    }
                                                }) />
                                        </label>
                                    </div>
                                    <label class="settings-check">
                                        <input type="checkbox"
                                            prop:checked=move || quick_action_form.get()
                                                .is_some_and(|action| action.enabled)
                                            on:change=move |event| quick_action_form.update(|action| {
                                                if let Some(action) = action {
                                                    action.enabled = event_target_checked(&event);
                                                }
                                            }) />
                                        <span>{move || t(locale.get(), "quick_actions.enabled")}</span>
                                    </label>
                                    <div class="row">
                                        <button type="button"
                                            on:click=move |_| quick_action_form.set(None)>
                                            {move || t(locale.get(), "settings.cancel")}
                                        </button>
                                        <button type="button" class="primary"
                                            data-testid="quick-action-save"
                                            disabled=move || {
                                                quick_action_busy.get()
                                                    || quick_action_form.get()
                                                        .is_none_or(|action| {
                                                            action.name.trim().is_empty()
                                                                || action.workflow_template_id.is_empty()
                                                        })
                                            }
                                            on:click=move |event| {
                                                save_quick_action_form.call(event);
                                            }>
                                            {move || t(locale.get(), "settings.save")}
                                        </button>
                                    </div>
                                </div>
                            }
                        })}
                        {move || quick_action_error.get().map(|error| view! {
                            <div class="settings-status fail" data-testid="quick-action-error">
                                {error}
                            </div>
                        })}
                        <div class="settings-list quick-action-list">
                            <For each=move || quick_actions.get() key=|action| action.id.clone()
                                children=move |action| {
                                    let workflow_name = workflow_templates
                                        .get_untracked()
                                        .into_iter()
                                        .find(|template| {
                                            template.id == action.workflow_template_id
                                        })
                                        .map(|template| template.name)
                                        .unwrap_or_else(|| action.workflow_template_id.clone());
                                    let workflow_id = action.workflow_template_id.clone();
                                    let edit_action = action.clone();
                                    let toggle_action = action.clone();
                                    let remove_id = action.id.clone();
                                    let is_builtin = action.builtin;
                                    view! {
                                        <div class="settings-list-row quick-action-row"
                                            data-testid="quick-action-row"
                                            data-action-id=action.id.clone()>
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">
                                                    {compose_icon(&action.icon)}
                                                    <strong>{quick_action_label(locale.get(), &action)}</strong>
                                                    {is_builtin.then(|| view! {
                                                        <small>{move || t(locale.get(), "quick_actions.builtin")}</small>
                                                    })}
                                                </span>
                                                <span class="settings-list-sub">{action.description}</span>
                                                <code>{workflow_name}</code>
                                            </div>
                                            <div class="settings-list-actions">
                                                <label class="toggle" title=move || {
                                                    t(locale.get(), "quick_actions.enabled")
                                                }>
                                                    <input type="checkbox"
                                                        data-testid="quick-action-toggle"
                                                        prop:checked=action.enabled
                                                        disabled=move || quick_action_busy.get()
                                                        on:change=move |event| {
                                                            let mut next = toggle_action.clone();
                                                            next.enabled = event_target_checked(&event);
                                                            persist_quick_action.call(next);
                                                        } />
                                                    <span class="toggle-track" aria-hidden="true"></span>
                                                </label>
                                                <button type="button" class="settings-list-use"
                                                    data-testid="quick-action-open-workflow"
                                                    on:click=move |_| {
                                                        selected_workflow_template
                                                            .set(Some(workflow_id.clone()));
                                                        go_settings_section.call("workflows".into());
                                                    }>
                                                    {move || t(locale.get(), "quick_actions.open_workflow")}
                                                </button>
                                                <button type="button" class="settings-list-edit"
                                                    data-testid="quick-action-edit"
                                                    title=move || t(locale.get(), "quick_actions.edit")
                                                    on:click=move |_| {
                                                        quick_action_form.set(Some(edit_action.clone()));
                                                        quick_action_error.set(None);
                                                    }>
                                                    {compose_icon("edit")}
                                                </button>
                                                {(!is_builtin).then(|| view! {
                                                    <button type="button" class="settings-list-remove"
                                                        data-testid="quick-action-delete"
                                                        title=move || t(locale.get(), "quick_actions.delete")
                                                        on:click=move |_| {
                                                            remove_quick_action.call(remove_id.clone());
                                                        }>
                                                        {compose_icon("close")}
                                                    </button>
                                                })}
                                            </div>
                                        </div>
                                    }
                                }
                            />
                        </div>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "workflows").then(|| view! {
                    <div class="settings-pane workflow-settings-pane">
                        {workflow_studio_view(
                            workflow_studio,
                            workflow_templates,
                            selected_workflow_template,
                            specialists,
                            models,
                            locale,
                            Callback::new(move |_: ()| {
                                go_settings_section.call("quick-actions".into());
                            }),
                        )}
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "specialists").then(|| {
                    if specialist_form_open.get() {
                        view! {
                            <div class="settings-pane settings-pane-subpage">
                                <div class="conn-form model-form">
                                    <div class="settings-form-grid">
                                        <label class="span-2">{move || t(locale.get(), "specialists.name")}
                                            <input prop:value=move || specialist_form.get().map(|f| f.name.clone()).unwrap_or_default()
                                                on:input=move |ev| specialist_form.update(|o| if let Some(o)=o { o.name = event_target_value(&ev); }) /></label>
                                        <label class="span-2">{move || t(locale.get(), "specialists.description")}
                                            <textarea prop:value=move || specialist_form.get().map(|f| f.description.clone()).unwrap_or_default()
                                                on:input=move |ev| specialist_form.update(|o| if let Some(o)=o { o.description = event_target_value(&ev); })></textarea></label>
                                        <label class="span-2">{move || t(locale.get(), "specialists.instructions")}
                                            <textarea rows="6"
                                                prop:disabled=move || specialist_form.get().map(|f| f.builtin).unwrap_or(false)
                                                prop:value=move || specialist_form.get().map(|f| f.instructions.clone()).unwrap_or_default()
                                                on:input=move |ev| specialist_form.update(|o| if let Some(o)=o { o.instructions = event_target_value(&ev); })></textarea></label>
                                        {move || specialist_form.get().filter(|f| f.builtin).map(|_| view! {
                                            <span class="hint span-2">{move || t(locale.get(), "specialists.builtin_locked")}</span>
                                        })}
                                        {move || specialist_form.get().filter(|f| !f.builtin).map(|_| view! {
                                            <span class="hint span-2">{move || t(locale.get(), "specialists.instructions.hint")}</span>
                                        })}
                                        <label class="span-2">{move || t(locale.get(), "specialists.model")}
                                            <select
                                                data-testid="reviewer-backend-select"
                                                on:change=move |ev| specialist_form.update(|o| if let Some(o)=o {
                                                    let value = dom_value(&ev);
                                                    if o.id == "reviewer" {
                                                        set_reviewer_backend(o, &value);
                                                    } else {
                                                        o.model_id = value;
                                                    }
                                                })>
                                                {move || if specialist_form.get().is_some_and(|f| f.id == "reviewer") {
                                                    view! {
                                                        <option value="http:"
                                                            prop:selected=move || specialist_form.get().is_some_and(|f| reviewer_backend_key(&f) == "http:")>
                                                            {t(locale.get(), "composer.reviewer.default_http")}
                                                        </option>
                                                        <option value="follow_session"
                                                            prop:selected=move || specialist_form.get().is_some_and(|f| reviewer_backend_key(&f) == "follow_session")>
                                                            {t(locale.get(), "composer.reviewer.follow_session")}
                                                        </option>
                                                    }.into_view()
                                                } else {
                                                    view! {
                                                        <option value=""
                                                            prop:selected=move || specialist_form.get().is_some_and(|f| f.model_id.is_empty())>
                                                            {t(locale.get(), "specialists.model.follow")}
                                                        </option>
                                                    }.into_view()
                                                }}
                                                {move || specialist_form.get()
                                                    .filter(|f| f.id == "reviewer")
                                                    .and_then(|reviewer| reviewer_missing_acp_profile_id(
                                                        &reviewer,
                                                        &acp_agents.get(),
                                                    ))
                                                    .map(|profile_id| {
                                                        let value = format!("acp:{profile_id}");
                                                        let label = format!(
                                                            "{} · {profile_id}",
                                                            t(locale.get(), "composer.reviewer.missing_acp"),
                                                        );
                                                        view! {
                                                            <option value=value prop:selected=true disabled=true
                                                                data-testid="reviewer-missing-acp-option">
                                                                {label}
                                                            </option>
                                                        }
                                                    })}
                                                {move || models.get().into_iter().filter(ModelProfile::is_chat_model).map(|m| {
                                                    let value = if specialist_form.get().is_some_and(|f| f.id == "reviewer") {
                                                        format!("http:{}", m.id)
                                                    } else {
                                                        m.id.clone()
                                                    };
                                                    let selected_value = value.clone();
                                                    view! {
                                                        <option value=value prop:selected=move || specialist_form.get().is_some_and(|f| {
                                                            if f.id == "reviewer" {
                                                                reviewer_backend_key(&f) == selected_value
                                                            } else {
                                                                f.model_id == selected_value
                                                            }
                                                        })>{m.label.clone()}</option>
                                                    }
                                                }).collect_view()}
                                                {move || specialist_form.get().is_some_and(|f| f.id == "reviewer").then(|| view! {
                                                    <optgroup label="ACP Agents">
                                                        {acp_agents.get().into_iter().map(|agent| {
                                                            let value = format!("acp:{}", agent.id);
                                                            let selected_value = value.clone();
                                                            view! {
                                                                <option value=value prop:selected=move || specialist_form.get().is_some_and(|f| {
                                                                    reviewer_backend_key(&f) == selected_value
                                                                })>{format!("{} · ACP", agent.label)}</option>
                                                            }
                                                        }).collect_view()}
                                                    </optgroup>
                                                })}
                                            </select>
                                        </label>
                                        {move || specialist_form.get().filter(|f| f.id == "reviewer").map(|reviewer| {
                                            let backend = reviewer_backend_label(
                                                &reviewer,
                                                &models.get(),
                                                &acp_agents.get(),
                                                &t(locale.get(), "composer.reviewer.follow_session"),
                                                &t(locale.get(), "composer.reviewer.missing_acp"),
                                            ).unwrap_or_else(|| t(locale.get(), "composer.reviewer.default_http"));
                                            view! {
                                                <span class="hint span-2" data-testid="reviewer-selected-backend">
                                                    {tf(locale.get(), "specialists.reviewer.selected_backend", &[("backend", &backend)])}
                                                </span>
                                                <span class="hint span-2">{move || t(locale.get(), "specialists.reviewer.test_hint")}</span>
                                            }
                                        })}
                                        <div class="span-2 settings-form-grid">
                                            <span class="span-2">{move || t(locale.get(), "specialists.skills")}</span>
                                            <label class="settings-check">
                                                <input type="checkbox"
                                                    prop:checked=move || specialist_form.get().map(|f| f.skills.is_none()).unwrap_or(true)
                                                    on:change=move |ev| specialist_form.update(|o| if let Some(o)=o {
                                                        o.skills = if event_target_checked(&ev) { None } else { Some(vec![]) };
                                                    }) />
                                                <span>{move || t(locale.get(), "specialists.inherit")}</span>
                                            </label>
                                            {move || specialist_form.get().filter(|f| f.skills.is_some()).map(|_| view! {
                                                <span class="hint span-2">{move || t(locale.get(), "specialists.skills.whitelist_hint")}</span>
                                            })}
                                            {move || specialist_form.get().is_some_and(|f| f.skills.is_some()).then(|| view! {
                                                <div class="span-2 dynamic-skill-picker specialist-skill-picker" data-testid="specialist-skill-picker">
                                                    {move || {
                                                        let selected = specialist_form.get()
                                                            .and_then(|f| f.skills)
                                                            .unwrap_or_default();
                                                        (!selected.is_empty()).then(|| view! {
                                                            <div class="dynamic-skill-selected" data-testid="specialist-selected-skills">
                                                                <For each=move || specialist_form.get()
                                                                        .and_then(|f| f.skills)
                                                                        .unwrap_or_default()
                                                                    key=|name| name.clone()
                                                                    children=move |name| {
                                                                        let remove_name = name.clone();
                                                                        view! {
                                                                            <button type="button" data-testid="specialist-selected-skill"
                                                                                aria-label=tf(
                                                                                    locale.get(),
                                                                                    "specialists.skills.remove",
                                                                                    &[("skill", &remove_name)],
                                                                                )
                                                                                on:click=move |_| specialist_form.update(|o| if let Some(o) = o {
                                                                                    if let Some(cur) = o.skills.as_mut() {
                                                                                        cur.retain(|n| n != &remove_name);
                                                                                    }
                                                                                })>
                                                                                <span>{name}</span>
                                                                                {compose_icon("close")}
                                                                            </button>
                                                                        }
                                                                    }
                                                                />
                                                            </div>
                                                        })
                                                    }}
                                                    <input type="search" class="dynamic-skill-search"
                                                        data-testid="specialist-skill-search"
                                                        autocomplete="off"
                                                        prop:value=move || specialist_skill_query.get()
                                                        prop:placeholder=move || t(locale.get(), "specialists.skills.search")
                                                        aria-label=move || t(locale.get(), "specialists.skills.search")
                                                        on:input=move |ev| specialist_skill_query.set(event_target_value(&ev)) />
                                                    <div class="dynamic-skill-results" data-testid="specialist-skill-results">
                                                        {move || {
                                                            if specialist_skill_query.get().trim().is_empty() {
                                                                view! {
                                                                    <span class="dynamic-skill-hint">{tf(
                                                                        locale.get(),
                                                                        "specialists.skills.search_hint",
                                                                        &[("count", &skills_list.get().len().to_string())],
                                                                    )}</span>
                                                                }.into_view()
                                                            } else if specialist_filtered_skills.get().is_empty() {
                                                                view! {
                                                                    <span class="dynamic-skill-hint">
                                                                        {t(locale.get(), "specialists.skills.no_results")}
                                                                    </span>
                                                                }.into_view()
                                                            } else {
                                                                ().into_view()
                                                            }
                                                        }}
                                                        <For each=move || specialist_filtered_skills.get()
                                                            key=|s| s.name.clone()
                                                            children=move |s| {
                                                                let name = s.name.clone();
                                                                let name_checked = name.clone();
                                                                view! {
                                                                    <label class="dynamic-skill-option" title=s.description.clone()
                                                                        data-testid="specialist-skill-option">
                                                                        <input type="checkbox"
                                                                            prop:checked=move || specialist_form.get()
                                                                                .and_then(|f| f.skills.clone())
                                                                                .unwrap_or_default()
                                                                                .contains(&name_checked)
                                                                            on:change=move |ev| {
                                                                                let on = event_target_checked(&ev);
                                                                                let name = name.clone();
                                                                                specialist_form.update(|o| if let Some(o) = o {
                                                                                    let mut cur = o.skills.clone().unwrap_or_default();
                                                                                    if on {
                                                                                        if !cur.contains(&name) { cur.push(name); }
                                                                                    } else {
                                                                                        cur.retain(|n| n != &name);
                                                                                    }
                                                                                    o.skills = Some(cur);
                                                                                });
                                                                            } />
                                                                        <span>{s.name}</span>
                                                                        <small>{s.scope}</small>
                                                                    </label>
                                                                }
                                                            }
                                                        />
                                                    </div>
                                                </div>
                                            })}
                                        </div>
                                    </div>
                                    {move || model_form_msg.get().map(|(ok, text)| view! {
                                        <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                                    })}
                                    <div class="row settings-footer">
                                        {move || specialist_form.get().is_some_and(|f| f.id == "reviewer").then(|| view! {
                                            <button type="button" data-testid="test-reviewer-backend"
                                                disabled=move || settings_busy.get()
                                                on:click=move |ev| test_reviewer_form.call(ev)>
                                                {move || t(locale.get(), "specialists.reviewer.test")}
                                            </button>
                                        })}
                                        {move || specialist_export_id.get().map(|id| view! {
                                            <button type="button" class="specialist-export-button" data-testid="specialist-export-form"
                                                title=move || t(locale.get(), "specialists.export.saved_hint")
                                                disabled=move || settings_busy.get()
                                                on:click=move |_| export_specialist.call((id.clone(), false))>
                                                {compose_icon("download")}
                                                <span>{move || t(locale.get(), "specialists.export")}</span>
                                            </button>
                                        })}
                                        <button type="button" disabled=move || settings_busy.get() on:click=move |_| close_settings_subpage.call(())>{move || t(locale.get(), "settings.cancel")}</button>
                                            <button type="button" class="primary" disabled=move || settings_busy.get() on:click=move |ev| save_specialist_form.call(ev)>{move || t(locale.get(), "settings.save")}</button>
                                    </div>
                                </div>
                            </div>
                        }.into_view()
                    } else {
                        view! {
                        <div class="settings-pane settings-pane-list natural-list-pane">
                            <div class="settings-toolbar settings-toolbar-end">
                                <span class="settings-filter">{move || {
                                    let n = specialists.get().len();
                                    format!("{} ({n})", t(locale.get(), "settings.nav.specialists"))
                                }}</span>
                                <details class="settings-add-menu">
                                    <summary>{move || t(locale.get(), "specialists.add")}{compose_icon("chevron-down")}</summary>
                                    <button type="button" on:click=move |ev| {
                                        close_details_ancestor(&ev);
                                        model_form_msg.set(None);
                                        specialist_skill_query.set(String::new());
                                        specialist_form.set(Some(Specialist {
                                            id: String::new(),
                                            name: String::new(),
                                            icon: "review".into(),
                                            color: "clay".into(),
                                            description: String::new(),
                                            instructions: String::new(),
                                            model_id: String::new(),
                                            review_backend: None,
                                            skills: None,
                                            connectors: None,
                                            builtin: false,
                                        }));
                                    }>{move || t(locale.get(), "specialists.add.scratch")}</button>
                                        <button type="button" on:click=move |ev| start_specialist_chat.call(ev)>
                                        {move || t(locale.get(), "specialists.add.chat")}
                                    </button>
                                    <button type="button" data-testid="specialist-import"
                                        disabled=move || settings_busy.get()
                                        on:click=move |ev| {
                                            close_details_ancestor(&ev);
                                            pick_specialist_import.call(());
                                        }>{move || t(locale.get(), "specialists.add.import")}</button>
                                </details>
                            </div>
                            {move || settings_message.get().map(|(ok, text)| view! {
                                <div class="settings-status" data-testid="specialists-status"
                                    class:ok=move || ok
                                    class:fail=move || !ok>{text}</div>
                            })}
                            // Global default for every subagent (#1638): delegate_tasks
                            // children and dispatch_subagent conversations. A Specialist's
                            // own binding and a conversation's choice still outrank it.
                            <div class="specialists-subagent-model" data-testid="subagent-model-field">
                                <label for="subagent-model-select">{move || t(locale.get(), "specialists.subagent_model")}</label>
                                <select id="subagent-model-select" data-testid="subagent-model-select"
                                    disabled=move || settings_busy.get()
                                    on:change=move |ev| set_subagent_model.call(event_target_value(&ev))>
                                    <option value="" prop:selected=move || subagent_model.get().is_empty()>
                                        {move || t(locale.get(), "specialists.subagent_model.follow")}
                                    </option>
                                    {move || models.get().into_iter().filter(ModelProfile::is_chat_model).map(|model| {
                                        let value = model.id.clone();
                                        let selected_id = model.id.clone();
                                        view! {
                                            <option value=value prop:selected=move || subagent_model.get() == selected_id>
                                                {model.label.clone()}
                                            </option>
                                        }
                                    }).collect_view()}
                                </select>
                                <span class="hint">{move || t(locale.get(), "specialists.subagent_model.hint")}</span>
                            </div>
                            <div class="conn-group-label">{move || t(locale.get(), "specialists.builtin")}</div>
                            <div class="settings-list">
                                <For each=move || { specialists.get().into_iter().filter(|s| s.builtin).collect::<Vec<_>>() } key=|s| s.id.clone() let:s>
                                    {
                                        let edit = s.clone();
                                        view! {
                                            <div class="settings-list-row settings-list-row-link"
                                                on:click=move |_| {
                                                    model_form_msg.set(None);
                                                    specialist_skill_query.set(String::new());
                                                    specialist_form.set(Some(edit.clone()));
                                                }>
                                                <div class="settings-list-main">
                                                    <span class="settings-list-title">{s.name.clone()}</span>
                                                    {(!s.description.is_empty()).then(|| view! {
                                                        <span class="settings-list-sub">{s.description.clone()}</span>
                                                    })}
                                                </div>
                                                <div class="settings-list-actions">
                                                    <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                                </div>
                                            </div>
                                        }
                                    }
                                </For>
                            </div>
                            <div class="conn-group-label">{move || t(locale.get(), "specialists.custom")}</div>
                            <div class="settings-list">
                                <For each=move || { specialists.get().into_iter().filter(|s| !s.builtin).collect::<Vec<_>>() } key=|s| s.id.clone() let:s>
                                    {
                                        let edit = s.clone();
                                        let del_id = s.id.clone();
                                        let export_id = s.id.clone();
                                        view! {
                                            <div class="settings-list-row settings-list-row-link"
                                                on:click=move |_| {
                                                    model_form_msg.set(None);
                                                    specialist_skill_query.set(String::new());
                                                    specialist_form.set(Some(edit.clone()));
                                                }>
                                                <div class="settings-list-main">
                                                    <span class="settings-list-title">{s.name.clone()}</span>
                                                    {(!s.description.is_empty()).then(|| view! {
                                                        <span class="settings-list-sub">{s.description.clone()}</span>
                                                    })}
                                                </div>
                                                <div class="settings-list-actions">
                                                    <button class="settings-list-export" type="button" data-testid="specialist-export"
                                                        title=move || t(locale.get(), "specialists.export")
                                                        aria-label=move || t(locale.get(), "specialists.export")
                                                        disabled=move || settings_busy.get()
                                                        on:click=move |ev| {
                                                            ev.stop_propagation();
                                                            export_specialist.call((export_id.clone(), false));
                                                        }>{compose_icon("download")}</button>
                                                    {(!s.builtin).then(|| { let id = del_id.clone(); view! {
                                                        <button class="settings-list-remove" type="button" title=move || t(locale.get(), "specialists.remove")
                                                            on:click=move |ev| {
                                                                ev.stop_propagation();
                                                                remove_specialist.call(id.clone());
                                                            }>{compose_icon("close")}</button>
                                                    }})}
                                                    <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                                </div>
                                            </div>
                                        }
                                    }
                                </For>
                            </div>
                        </div>
                        }.into_view()
                    }
                })}
                {move || (settings_section.get() == "memory").then(|| {
                    if memory_selected.get().is_some() {
                        view! {
                            <div class="settings-pane settings-pane-subpage">
                                {move || memory_selected.get().map(|name| {
                                    let name_del = name.clone();
                                    let name_save = name.clone();
                                    view! {
                                        <div class="memory-editor-inner memory-editor-page">
                                            <textarea class="memory-editor-text" prop:value=move || memory_editor.get()
                                                on:input=move |ev| memory_editor.set(event_target_value(&ev))></textarea>
                                            {move || memory_msg.get().map(|(ok, text)| view! {
                                                <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                                            })}
                                            <div class="row settings-footer">
                                                <button type="button" class="memory-delete-btn"
                                                    on:click=move |_| {
                                                        let n = name_del.clone();
                                                        let project_id = memory_view
                                                            .get_untracked()
                                                            .map(|view| view.project_id)
                                                            .unwrap_or_default();
                                                        spawn_local(async move {
                                                            let arg = to_value(&serde_json::json!({
                                                                "name": n,
                                                                "projectId": project_id,
                                                            }))
                                                            .unwrap();
                                                            if let Ok(files) = invoke_checked("delete_memory_file", arg).await {
                                                                if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<MemoryFile>>(files) {
                                                                    memory_view.update(|o| if let Some(o)=o { o.files = list; });
                                                                    close_settings_subpage.call(());
                                                                }
                                                            }
                                                        });
                                                    }>{move || t(locale.get(), "memory.delete")}</button>
                                                <button type="button" class="primary" on:click=move |_| {
                                                    let n = name_save.clone();
                                                    let content = memory_editor.get();
                                                    let project_id = memory_view
                                                        .get_untracked()
                                                        .map(|view| view.project_id)
                                                        .unwrap_or_default();
                                                    spawn_local(async move {
                                                        let arg = to_value(&serde_json::json!({
                                                            "name": n,
                                                            "content": content,
                                                            "projectId": project_id,
                                                        }))
                                                        .unwrap();
                                                        match invoke_checked("write_memory_file", arg).await {
                                                            Ok(v) => {
                                                                if let Ok(files) = serde_wasm_bindgen::from_value::<Vec<MemoryFile>>(v) {
                                                                    memory_view.update(|o| if let Some(o)=o { o.files = files; });
                                                                }
                                                                memory_msg.set(Some((true, t(locale.get(), "memory.save").into())));
                                                            }
                                                            Err(e) => memory_msg.set(Some((false, js_error_text(e)))),
                                                        }
                                                    });
                                                }>{move || t(locale.get(), "memory.save")}</button>
                                            </div>
                                        </div>
                                    }
                                })}
                            </div>
                        }.into_view()
                    } else {
                        view! {
                        <div class="settings-pane settings-pane-list memory-settings-pane">
                            <div class="settings-toolbar settings-toolbar-end">
                                <div class="memory-project" data-testid="memory-project">
                                    <div class="memory-project-picker">
                                        <button
                                            type="button"
                                            class="settings-filter memory-project-trigger"
                                            data-testid="memory-project-select"
                                            aria-haspopup="listbox"
                                            aria-expanded=move || memory_project_menu_open.get().to_string()
                                            aria-label=move || t(locale.get(), "memory.choose_project")
                                            attr:data-project-id=move || {
                                                memory_view
                                                    .get()
                                                    .map(|view| view.project_id)
                                                    .unwrap_or_default()
                                            }
                                            class:active=move || memory_project_menu_open.get()
                                            on:click=move |_| {
                                                memory_project_menu_open.update(|open| *open = !*open);
                                            }>
                                            <span class="memory-project-name">{move || {
                                                let view = memory_view.get();
                                                let id = view.as_ref().map(|v| v.project_id.as_str()).unwrap_or("");
                                                let name = memory_projects
                                                    .get()
                                                    .into_iter()
                                                    .find(|p| p.id == id)
                                                    .map(|p| {
                                                        if p.name.trim().is_empty() {
                                                            p.id
                                                        } else {
                                                            p.name
                                                        }
                                                    })
                                                    .or_else(|| {
                                                        view.as_ref().map(|v| v.project_name.clone())
                                                            .filter(|name| !name.trim().is_empty())
                                                    })
                                                    .unwrap_or_else(|| {
                                                        t(locale.get(), "settings.nav.memory")
                                                    });
                                                let n = view.map(|v| v.files.len()).unwrap_or(0);
                                                format!("{name} ({n})")
                                            }}</span>
                                            <span class="caret" aria-hidden="true">{crate::app_support::compose_icon("chevron-down")}</span>
                                        </button>
                                        {move || memory_project_menu_open.get().then(|| view! {
                                            <div class="memory-project-backdrop"
                                                data-testid="memory-project-backdrop"
                                                on:mousedown=move |ev: web_sys::MouseEvent| {
                                                    ev.prevent_default();
                                                    memory_project_menu_open.set(false);
                                                }></div>
                                            <div class="memory-project-menu" role="listbox"
                                                data-testid="memory-project-menu"
                                                aria-label=move || t(locale.get(), "memory.choose_project")
                                                on:mousedown=|ev: web_sys::MouseEvent| ev.stop_propagation()
                                                on:click=|ev: web_sys::MouseEvent| ev.stop_propagation()>
                                                <div class="memory-project-menu-list">
                                                    <For
                                                        each=move || memory_projects.get()
                                                        key=|p| p.id.clone()
                                                        let:project>
                                                        {
                                                            let id = project.id.clone();
                                                            let id_aria = id.clone();
                                                            let id_active = id.clone();
                                                            let id_check = id.clone();
                                                            let id_pick = id.clone();
                                                            let name = if project.name.trim().is_empty() {
                                                                project.id.clone()
                                                            } else {
                                                                project.name.clone()
                                                            };
                                                            let desc = project.description.clone();
                                                            view! {
                                                                <button type="button"
                                                                    class="memory-project-option"
                                                                    role="option"
                                                                    data-testid=format!("memory-project-option-{id}")
                                                                    aria-selected=move || {
                                                                        memory_view
                                                                            .get()
                                                                            .map(|view| view.project_id == id_aria)
                                                                            .unwrap_or(false)
                                                                            .to_string()
                                                                    }
                                                                    class:active=move || {
                                                                        memory_view
                                                                            .get()
                                                                            .map(|view| view.project_id == id_active)
                                                                            .unwrap_or(false)
                                                                    }
                                                                    on:mousedown=move |ev: web_sys::MouseEvent| {
                                                                        ev.prevent_default();
                                                                        ev.stop_propagation();
                                                                        load_memory_project.call(id_pick.clone());
                                                                    }>
                                                                    <span class="memory-project-option-text">
                                                                        <span class="memory-project-option-name">{name}</span>
                                                                        {(!desc.trim().is_empty()).then(|| view! {
                                                                            <span class="memory-project-option-desc">{desc.clone()}</span>
                                                                        })}
                                                                    </span>
                                                                    {move || {
                                                                        let selected = memory_view
                                                                            .get()
                                                                            .map(|view| view.project_id == id_check)
                                                                            .unwrap_or(false);
                                                                        selected.then(|| view! {
                                                                            <span class="memory-project-option-check" aria-hidden="true">{crate::app_support::compose_icon("check")}</span>
                                                                        })
                                                                    }}
                                                                </button>
                                                            }
                                                        }
                                                    </For>
                                                </div>
                                            </div>
                                        })}
                                    </div>
                                </div>
                                <div class="settings-toolbar-actions memory-toolbar-actions">
                                    <span class="memory-toggle-label">{move || t(locale.get(), "memory.enabled_label")}</span>
                                    <label class="toggle" title=move || t(locale.get(), "settings.nav.memory")>
                                        <input type="checkbox" prop:checked=move || memory_view.get().map(|v| v.enabled).unwrap_or(true)
                                            on:change=move |ev| {
                                                let on = event_target_checked(&ev);
                                                let project_id = memory_view
                                                    .get_untracked()
                                                    .map(|view| view.project_id)
                                                    .unwrap_or_default();
                                                spawn_local(async move {
                                                    let arg = to_value(&serde_json::json!({
                                                        "enabled": on,
                                                        "projectId": project_id,
                                                    }))
                                                    .unwrap();
                                                    if let Ok(v) = invoke_checked("set_memory_enabled", arg).await {
                                                        if let Ok(view) = serde_wasm_bindgen::from_value::<MemoryView>(v) {
                                                            memory_view.set(Some(view));
                                                        }
                                                    }
                                                });
                                            } />
                                        <span class="toggle-track" aria-hidden="true"></span>
                                    </label>
                                </div>
                            </div>
                            {move || memory_msg.get().map(|(ok, text)| view! {
                                <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                            })}
                            {move || {
                                let off = memory_view.get().map(|v| !v.enabled).unwrap_or(false);
                                off.then(|| view! {
                                <div class="memory-off-banner">
                                    <span>{move || t(locale.get(), "memory.off_banner")}</span>
                                    <button type="button" class="settings-add-btn" on:click=move |_| {
                                        let project_id = memory_view
                                            .get_untracked()
                                            .map(|view| view.project_id)
                                            .unwrap_or_default();
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({
                                                "enabled": true,
                                                "projectId": project_id,
                                            }))
                                            .unwrap();
                                            if let Ok(v) = invoke_checked("set_memory_enabled", arg).await {
                                                if let Ok(view) = serde_wasm_bindgen::from_value::<MemoryView>(v) {
                                                    memory_view.set(Some(view));
                                                }
                                            }
                                        });
                                    }>{move || t(locale.get(), "memory.turn_on")}</button>
                                </div>
                                })
                            }}
                            <div class="memory-collections">
                            <section class="settings-card memory-project-card" data-testid="memory-project-card">
                            <div class="settings-card-heading"><h3>{move || t(locale.get(), "memory.scope_hint")}</h3>
                                    <button type="button" class="settings-add-btn" data-testid="memory-add-note"
                                        on:click=move |_| {
                                            if let Some(today) = memory_view.get().map(|v| v.today_file) {
                                                load_memory_file.call(today);
                                            }
                                        }>{move || t(locale.get(), "memory.add")}</button>
                            </div>
                            <div class="settings-list" data-testid="memory-notes">
                                <For each=move || memory_view.get().map(|v| v.files).unwrap_or_default()
                                    key=|f| f.name.clone() let:f>
                                    {
                                        let pick = f.name.clone();
                                        view! {
                                            <div class="settings-list-row settings-list-row-link"
                                                on:click=move |_| load_memory_file.call(pick.clone())>
                                                <span class="memory-note-icon" aria-hidden="true">{compose_icon("doc")}</span>
                                                <div class="settings-list-main">
                                                    <span class="settings-list-title">{f.name.clone()}</span>
                                                </div>
                                                <div class="settings-list-actions">
                                                    <span class="memory-note-size">{format_bytes(f.bytes)}</span>
                                                    <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                                </div>
                                            </div>
                                        }
                                    }
                                </For>
                                {move || {
                                    let empty = memory_view.get().map(|v| v.files.is_empty()).unwrap_or(true);
                                    empty.then(|| view! {
                                        <div class="memory-empty">
                                            <span class="memory-empty-icon" aria-hidden="true">{compose_icon("doc")}</span>
                                            <span>{move || t(locale.get(), "memory.empty")}</span>
                                        </div>
                                    })
                                }}
                            </div>
                            <div class="memory-project-footer">
                                    <button type="button" class="memory-clear-btn" on:click=move |_| {
                                        let project_id = memory_view
                                            .get_untracked()
                                            .map(|view| view.project_id)
                                            .unwrap_or_default();
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({
                                                "projectId": project_id,
                                            }))
                                            .unwrap();
                                            let v = invoke("clear_memory", arg).await;
                                            if let Ok(files) = serde_wasm_bindgen::from_value::<Vec<MemoryFile>>(v) {
                                                memory_view.update(|o| if let Some(o)=o { o.files = files; });
                                                reset_memory_browse();
                                            }
                                        });
                                    }>{move || t(locale.get(), "memory.clear_all")}</button>
                            </div>
                            </section>
                            <section class="settings-card memory-global-card" data-testid="memory-global-card">
                            <div class="cred-group-heading memory-global-heading">
                                <span class="conn-group-label">{move || t(locale.get(), "memory.global_scope")}</span>
                                <button type="button" class="settings-add-btn memory-global-add-btn"
                                    data-testid="global-memory-add"
                                    disabled=move || global_memory_busy.get()
                                    on:click=move |_| {
                                        global_memory_edit_id.set(Some(String::new()));
                                        global_memory_editor.set(String::new());
                                        memory_msg.set(None);
                                    }>{move || t(locale.get(), "memory.global_add")}</button>
                            </div>
                            <p class="model-empty-hint memory-global-timing">
                                {move || t(locale.get(), "memory.global_timing_hint")}
                            </p>
                            {move || global_memory_edit_id.get().map(|id| {
                                let save_id = id.clone();
                                view! {
                                    <div class="global-memory-editor" data-testid="global-memory-editor">
                                        <textarea class="memory-editor-text"
                                            aria-label=move || t(locale.get(), "memory.proposal.content")
                                            prop:value=move || global_memory_editor.get()
                                            disabled=move || global_memory_busy.get()
                                            on:input=move |event| global_memory_editor.set(event_target_value(&event))></textarea>
                                        <div class="row">
                                            <button type="button"
                                                disabled=move || global_memory_busy.get()
                                                on:click=move |_| {
                                                    global_memory_edit_id.set(None);
                                                    global_memory_editor.set(String::new());
                                                }>{move || t(locale.get(), "settings.cancel")}</button>
                                            <button type="button" class="primary"
                                                disabled=move || global_memory_busy.get()
                                                    || global_memory_editor.get().trim().is_empty()
                                                on:click=move |_| {
                                                    let id = save_id.clone();
                                                    let content = global_memory_editor.get_untracked().trim().to_string();
                                                    if content.is_empty() {
                                                        memory_msg.set(Some((false, t(
                                                            locale.get_untracked(),
                                                            "memory.proposal.empty",
                                                        ).into())));
                                                        return;
                                                    }
                                                    global_memory_busy.set(true);
                                                    spawn_local(async move {
                                                        if id.is_empty() {
                                                            let arg = to_value(&serde_json::json!({
                                                                "content": content.clone(),
                                                            })).unwrap();
                                                            match invoke_checked("create_global_memory", arg).await {
                                                                Ok(value) => {
                                                                    match serde_wasm_bindgen::from_value::<GlobalMemory>(value) {
                                                                        Ok(memory) => {
                                                                            memory_view.update(|view| {
                                                                                if let Some(view) = view {
                                                                                    view.global_memories.insert(0, memory);
                                                                                }
                                                                            });
                                                                            global_memory_edit_id.set(None);
                                                                            global_memory_editor.set(String::new());
                                                                            memory_msg.set(Some((true, t(
                                                                                locale.get_untracked(),
                                                                                "memory.global_created",
                                                                            ).into())));
                                                                        }
                                                                        Err(error) => memory_msg.set(Some((false, error.to_string()))),
                                                                    }
                                                                }
                                                                Err(error) => memory_msg.set(Some((false, js_error_text(error)))),
                                                            }
                                                            global_memory_busy.set(false);
                                                            return;
                                                        }
                                                        let arg = to_value(&serde_json::json!({
                                                            "id": id.clone(),
                                                            "content": content.clone(),
                                                        })).unwrap();
                                                        match invoke_checked("update_global_memory", arg).await {
                                                            Ok(_) => {
                                                                memory_view.update(|view| {
                                                                    if let Some(view) = view {
                                                                        if let Some(memory) = view.global_memories
                                                                            .iter_mut()
                                                                            .find(|memory| memory.id == id)
                                                                        {
                                                                            memory.content = content;
                                                                        }
                                                                    }
                                                                });
                                                                global_memory_edit_id.set(None);
                                                                global_memory_editor.set(String::new());
                                                                memory_msg.set(Some((true, t(
                                                                    locale.get_untracked(),
                                                                    "memory.global_updated",
                                                                ).into())));
                                                            }
                                                            Err(error) => memory_msg.set(Some((false, js_error_text(error)))),
                                                        }
                                                        global_memory_busy.set(false);
                                                    });
                                                }>{move || t(locale.get(), "memory.global_save")}</button>
                                        </div>
                                    </div>
                                }
                            })}
                            <div class="settings-list" data-testid="global-memories">
                                <For each=move || memory_view.get().map(|v| v.global_memories).unwrap_or_default()
                                    key=|memory| (memory.id.clone(), memory.content.clone()) let:memory>
                                    {
                                        let id = memory.id.clone();
                                        let edit_id = memory.id.clone();
                                        let edit_content = memory.content.clone();
                                        view! {
                                            <div class="settings-list-row">
                                                <div class="settings-list-main">
                                                    <span class="settings-list-title global-memory-content">{memory.content}</span>
                                                </div>
                                                <div class="settings-list-actions">
                                                    <button type="button" class="settings-list-edit"
                                                        aria-label=move || t(locale.get(), "memory.global_edit")
                                                        title=move || t(locale.get(), "memory.global_edit")
                                                        on:click=move |_| {
                                                            global_memory_edit_id.set(Some(edit_id.clone()));
                                                            global_memory_editor.set(edit_content.clone());
                                                            memory_msg.set(None);
                                                        }>{compose_icon("edit")}</button>
                                                    <button type="button" class="settings-list-remove"
                                                        aria-label=move || t(locale.get(), "memory.global_delete")
                                                        title=move || t(locale.get(), "memory.global_delete")
                                                        on:click=move |_| {
                                                            let id = id.clone();
                                                            spawn_local(async move {
                                                                let arg = to_value(&serde_json::json!({ "id": id.clone() })).unwrap();
                                                                match invoke_checked("delete_global_memory", arg).await {
                                                                    Ok(_) => {
                                                                        memory_view.update(|view| {
                                                                            if let Some(view) = view {
                                                                                view.global_memories.retain(|memory| memory.id != id);
                                                                            }
                                                                        });
                                                                        if global_memory_edit_id.get_untracked().as_deref() == Some(id.as_str()) {
                                                                            global_memory_edit_id.set(None);
                                                                            global_memory_editor.set(String::new());
                                                                        }
                                                                        memory_msg.set(Some((true, t(
                                                                            locale.get_untracked(),
                                                                            "memory.global_deleted",
                                                                        ).into())));
                                                                    }
                                                                    Err(error) => memory_msg.set(Some((false, js_error_text(error)))),
                                                                }
                                                            });
                                                        }>{compose_icon("close")}</button>
                                                </div>
                                            </div>
                                        }
                                    }
                                </For>
                                {move || {
                                    let empty = memory_view
                                        .get()
                                        .map(|view| view.global_memories.is_empty())
                                        .unwrap_or(true);
                                    empty.then(|| view! {
                                        <div class="memory-empty">
                                            <span class="memory-empty-icon" aria-hidden="true">{compose_icon("doc")}</span>
                                            <span>{move || t(locale.get(), "memory.global_empty")}</span>
                                        </div>
                                    })
                                }}
                            </div>
                            </section>
                            </div>
                        </div>
                        }.into_view()
                    }
                })}
                {move || (settings_section.get() == "hooks").then(|| view! {
                    <crate::hooks_settings::HooksSettingsView
                        auto_failure_analysis=auto_failure_analysis
                        save_auto_failure_analysis=save_auto_failure_analysis
                        reviewer_label=Signal::derive(move || {
                            specialists.get().into_iter()
                                .find(|specialist| specialist.id == "reviewer")
                                .and_then(|reviewer| reviewer_backend_label(
                                    &reviewer,
                                    &models.get(),
                                    &acp_agents.get(),
                                    &t(locale.get(), "composer.reviewer.follow_session"),
                                    &t(locale.get(), "composer.reviewer.missing_acp"),
                                ))
                                .unwrap_or_else(|| t(locale.get(), "composer.reviewer.default_http"))
                        })
                        open_reviewer=Callback::new(move |_: ()| {
                            go_settings_section.call("specialists".into());
                            if let Some(reviewer) = specialists.get_untracked().into_iter().find(|specialist| specialist.id == "reviewer") {
                                specialist_form.set(Some(reviewer));
                            }
                        }) />
                }.into_view())}
                {move || (settings_section.get() == "plugins").then(|| view! {
                    <div class="settings-pane settings-pane-list">
                        {move || plugin_install_open.get().then(|| view! {
                            <div class="overlay" on:click=move |_| plugin_install_open.set(false)>
                                <section class="modal plugin-install-dialog" role="dialog"
                                    aria-modal="true" aria-labelledby="plugin-install-title"
                                    data-testid="plugin-settings" on:click=|event| event.stop_propagation()>
                                    <div class="plugin-install-dialog-head">
                                        <div>
                                            <h3 id="plugin-install-title">{move || t(locale.get(), "plugins.install_title")}</h3>
                                            <p class="hint">{move || t(locale.get(), "plugins.install_safety")}</p>
                                        </div>
                                        <button type="button" class="ps-close"
                                            title=move || t(locale.get(), "plugins.install_close")
                                            aria-label=move || t(locale.get(), "plugins.install_close")
                                            on:click=move |_| plugin_install_open.set(false)>
                                            {compose_icon("close")}
                                        </button>
                                    </div>
                                    <div class="plugin-install-modes" role="tablist">
                                        <button type="button" role="tab"
                                            aria-selected=move || (plugin_install_mode.get() == "local").to_string()
                                            class:active=move || plugin_install_mode.get() == "local"
                                            on:click=move |_| plugin_install_mode.set("local".into())>
                                            {move || t(locale.get(), "plugins.source_local")}
                                        </button>
                                        <button type="button" role="tab"
                                            aria-selected=move || (plugin_install_mode.get() == "remote").to_string()
                                            class:active=move || plugin_install_mode.get() == "remote"
                                            on:click=move |_| plugin_install_mode.set("remote".into())>
                                            {move || t(locale.get(), "plugins.source_remote")}
                                        </button>
                                    </div>
                                    {move || if plugin_install_mode.get() == "local" {
                                        view! {
                                            <div class="plugin-install-fields">
                                                <div class="settings-field-wide">
                                                    <span>{move || t(locale.get(), "plugins.zip_file")}</span>
                                                    <div class="plugin-local-source">
                                                        <input type="text" readonly
                                                            aria-label=move || t(locale.get(), "plugins.zip_file")
                                                            placeholder=move || t(locale.get(), "plugins.no_zip_selected")
                                                            prop:value=move || plugin_source.get() />
                                                        <button type="button" data-testid="choose-plugin-zip"
                                                            on:click=move |_| spawn_local(async move {
                                                                let picked = invoke("pick_plugin_source", JsValue::UNDEFINED).await;
                                                                if let Some(path) = picked.as_string() {
                                                                    plugin_source.set(path);
                                                                }
                                                            })>
                                                            {move || t(locale.get(), "plugins.choose_zip")}
                                                        </button>
                                                    </div>
                                                </div>
                                                <label class="settings-field-wide">
                                                    <span>{move || t(locale.get(), "plugins.sha256_optional")}</span>
                                                    <input type="text" autocomplete="off" spellcheck="false"
                                                        placeholder=move || t(locale.get(), "plugins.sha256_hint")
                                                        prop:value=move || plugin_checksum.get()
                                                        on:input=move |event| plugin_checksum.set(event_target_input(&event).value()) />
                                                </label>
                                                <button type="button" class="btn-primary" data-testid="install-plugin"
                                                    disabled=move || {
                                                        let checksum = plugin_checksum.get();
                                                        plugin_source.get().is_empty()
                                                            || (!checksum.trim().is_empty() && !valid_sha256(&checksum))
                                                    }
                                                    on:click=move |_| {
                                                        let expected = plugin_checksum.get().trim().to_string();
                                                        install_plugin_from.call((
                                                            plugin_source.get(),
                                                            (!expected.is_empty()).then_some(expected),
                                                        ));
                                                    }>
                                                    {move || t(locale.get(), "plugins.install_action")}
                                                </button>
                                            </div>
                                        }.into_view()
                                    } else {
                                        view! {
                                            <div class="plugin-install-fields">
                                                <label class="settings-field-wide">
                                                    <span>{move || t(locale.get(), "plugins.url")}</span>
                                                    <input type="url" autocomplete="off" spellcheck="false"
                                                        placeholder="https://github.com/…/plugin.zip"
                                                        prop:value=move || plugin_url.get()
                                                        on:input=move |event| plugin_url.set(event_target_input(&event).value()) />
                                                </label>
                                                <label class="settings-field-wide">
                                                    <span>{move || t(locale.get(), "plugins.sha256_required")}</span>
                                                    <input type="text" autocomplete="off" spellcheck="false"
                                                        placeholder=move || t(locale.get(), "plugins.sha256_hint")
                                                        prop:value=move || plugin_checksum.get()
                                                        on:input=move |event| plugin_checksum.set(event_target_input(&event).value()) />
                                                </label>
                                                <button type="button" class="btn-primary"
                                                    disabled=move || plugin_url.get().trim().is_empty() || !valid_sha256(&plugin_checksum.get())
                                                    on:click=move |_| install_plugin_url.call((
                                                        plugin_url.get().trim().to_string(),
                                                        plugin_checksum.get().trim().to_string(),
                                                    ))>
                                                    {move || t(locale.get(), "plugins.install_url")}
                                                </button>
                                            </div>
                                        }.into_view()
                                    }}
                                </section>
                            </div>
                        })}
                        <div class="settings-toolbar plugin-toolbar">
                            <span class="settings-filter">{move || {
                                let total = plugins_list.get().len();
                                let enabled = plugins_list.get().iter().filter(|plugin| plugin.enabled).count();
                                tf(locale.get(), "plugins.summary", &[
                                    ("enabled", &enabled.to_string()),
                                    ("total", &total.to_string()),
                                ])
                            }}</span>
                            <input class="settings-search" type="text" inputmode="search"
                                autocomplete="off" spellcheck="false"
                                placeholder=move || t(locale.get(), "plugins.search")
                                prop:value=move || plugin_search.get()
                                on:input=move |event| plugin_search.set(event_target_input(&event).value()) />
                            <button type="button" class="primary" on:click=move |_| {
                                plugin_checksum.set(String::new());
                                plugin_source.set(String::new());
                                plugin_url.set(String::new());
                                plugin_install_mode.set("local".into());
                                plugin_install_open.set(true);
                            }>
                                {move || t(locale.get(), "plugins.install_action")}
                            </button>
                        </div>
                        {move || plugins_msg.get().map(|(ok, text)| view! {
                            <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                        })}
                        <div class="settings-list plugin-list">
                            <For each=move || {
                                let query = plugin_search.get().trim().to_lowercase();
                                plugins_list.get().into_iter().filter(|plugin| {
                                    query.is_empty()
                                        || plugin.display_name.to_lowercase().contains(&query)
                                        || plugin.id.to_lowercase().contains(&query)
                                        || plugin.description.to_lowercase().contains(&query)
                                }).collect::<Vec<_>>()
                            }
                                key=|plugin| format!("{}:{}:{}", plugin.id, plugin.version, plugin.enabled)
                                let:plugin>
                                {
                                    let toggle_id = plugin.id.clone();
                                    let toggle_version = plugin.version.clone();
                                    let use_id = plugin.id.clone();
                                    let use_version = plugin.version.clone();
                                    let use_name = plugin.display_name.clone();
                                    let use_skills = plugin.skill_names.clone();
                                    let remove_id = plugin.id.clone();
                                    let remove_version = plugin.version.clone();
                                    let remove_name = plugin.display_name.clone();
                                    let command = plugin.commands.join(" · ");
                                    let skills = if plugin.skill_names.is_empty() {
                                        plugin.skill_count.to_string()
                                    } else {
                                        plugin.skill_names.join(", ")
                                    };
                                    let mcp = if command.is_empty() {
                                        plugin.mcp_server_count.to_string()
                                    } else {
                                        format!("{} · {}", plugin.mcp_server_count, command)
                                    };
                                    let runtime_errors = plugin.runtime_errors.join(" · ");
                                    let runtime_unavailable = plugin.runtime_status == "unavailable";
                                    let runtime_label_key = match plugin.runtime_status.as_str() {
                                        "ready" => "plugins.runtime_ready",
                                        "unavailable" => "plugins.runtime_unavailable",
                                        _ => "plugins.runtime_not_applicable",
                                    };
                                    let trust = plugin.trust_state.clone();
                                    let enabled = plugin.enabled;
                                    view! {
                                        <article class="settings-list-row plugin-row" data-plugin-id=plugin.id.clone()>
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">
                                                    {plugin.display_name.clone()}
                                                    <span class="settings-list-version">{format!(" v{}", plugin.version)}</span>
                                                </span>
                                                {(!plugin.description.is_empty()).then(|| {
                                                    let description = plugin.description.clone();
                                                    view! { <span class="settings-list-sub">{description}</span> }
                                                })}
                                                <div class="plugin-state-line">
                                                    <span class="plugin-state" class:enabled=enabled>
                                                        {move || t(locale.get(), if enabled { "plugins.enabled_project" } else { "plugins.disabled_project" })}
                                                    </span>
                                                    <span class="plugin-runtime" class:fail=runtime_unavailable>
                                                        {move || t(locale.get(), runtime_label_key)}
                                                    </span>
                                                </div>
                                                <details class="skill-tags-editor plugin-details">
                                                    <summary>{compose_icon("chevron-right")}<span>{move || t(locale.get(), "plugins.details")}</span></summary>
                                                    <dl class="plugin-detail-grid">
                                                        <dt>{move || t(locale.get(), "plugins.provides_skills")}</dt>
                                                        <dd>{skills}</dd>
                                                        <dt>{move || t(locale.get(), "plugins.mcp_servers")}</dt>
                                                        <dd>{mcp}</dd>
                                                        <dt>{move || t(locale.get(), "plugins.verify")}</dt>
                                                        <dd>{trust}</dd>
                                                        {(!runtime_errors.is_empty()).then(|| view! {
                                                            <dt>{move || t(locale.get(), "plugins.runtime")}</dt>
                                                            <dd class="fail">{runtime_errors}</dd>
                                                        })}
                                                    </dl>
                                                </details>
                                            </div>
                                            <div class="settings-list-actions plugin-actions">
                                                <button type="button" class="plugin-use-button"
                                                    disabled=runtime_unavailable
                                                    on:click=move |_| use_plugin.call((
                                                        use_id.clone(),
                                                        use_version.clone(),
                                                        use_name.clone(),
                                                        use_skills.clone(),
                                                        enabled,
                                                    ))>
                                                    {move || t(locale.get(), if enabled { "plugins.use_new_session" } else { "plugins.enable_and_use" })}
                                                </button>
                                                <button class="settings-list-remove" type="button"
                                                    title=move || t(locale.get(), "plugins.remove")
                                                    on:click=move |_| delete_confirm.set(Some(DeleteConfirm::Plugin {
                                                        id: remove_id.clone(),
                                                        version: remove_version.clone(),
                                                        label: remove_name.clone(),
                                                    }))>
                                                    {compose_icon("close")}
                                                </button>
                                                <label class="toggle" title=move || t(locale.get(), if enabled { "plugins.disable_project" } else { "plugins.enable_project" })>
                                                    <input type="checkbox" prop:checked=enabled
                                                        on:change=move |event| set_plugin_enabled.call((
                                                            toggle_id.clone(),
                                                            toggle_version.clone(),
                                                            event_target_checked(&event),
                                                        )) />
                                                    <span class="toggle-track" aria-hidden="true"></span>
                                                </label>
                                            </div>
                                        </article>
                                    }
                                }
                            </For>
                        </div>
                        {move || {
                            let query = plugin_search.get().trim().to_lowercase();
                            let has_match = plugins_list.get().iter().any(|plugin| {
                                query.is_empty()
                                    || plugin.display_name.to_lowercase().contains(&query)
                                    || plugin.id.to_lowercase().contains(&query)
                                    || plugin.description.to_lowercase().contains(&query)
                            });
                            (!has_match).then(|| view! {
                                <p class="skill-filter-empty">{move || t(locale.get(), if plugins_list.get().is_empty() { "plugins.empty" } else { "plugins.no_match" })}</p>
                            })
                        }}
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "browser").then(|| view! {
                    <div class="settings-pane settings-pane-list browser-filter-pane" data-testid="browser-url-filters">
                        <section class="settings-card browser-behavior-card">
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "browser.auto_launch")}</strong>
                                <span>{move || t(locale.get(), "browser.auto_launch_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="browser-auto-launch"
                                    prop:checked=move || browser_auto_launch.get()
                                    on:change=move |ev| save_browser_auto_launch.call(event_target_checked(&ev)) />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        <div class="appearance-config-row">
                            <div>
                                <strong id="browser-launch-target-label">{move || t(locale.get(), "browser.launch_target")}</strong>
                                <span>{move || t(locale.get(), "browser.launch_target_hint")}</span>
                            </div>
                            <div class="browser-launch-target">
                                <select data-testid="browser-launch-target" aria-labelledby="browser-launch-target-label"
                                    disabled=move || browser_filters_busy.get()
                                    on:change=move |ev| save_browser_launch_target.call(dom_value(&ev))>
                                    {move || browser_launch_options(locale.get(), &browser_launch.get())
                                        .into_iter()
                                        .map(|(value, label, selected)| view! {
                                            <option value=value prop:selected=selected>{label}</option>
                                        })
                                        .collect_view()}
                                </select>
                                <button type="button" class="settings-add-btn" data-testid="browser-launch-pick"
                                    disabled=move || browser_filters_busy.get()
                                    on:click=pick_browser_program>
                                    {move || t(locale.get(), "browser.launch_target_pick")}
                                </button>
                            </div>
                        </div>
                        <div class="appearance-config-row">
                            <div>
                                <strong>{move || t(locale.get(), "browser.auto_close_tabs")}</strong>
                                <span>{move || t(locale.get(), "browser.auto_close_tabs_hint")}</span>
                            </div>
                            <label class="toggle">
                                <input type="checkbox" data-testid="browser-auto-close-tabs"
                                    prop:checked=move || browser_auto_close_tabs.get()
                                    on:change=move |ev| save_browser_auto_close_tabs.call(event_target_checked(&ev)) />
                                <span class="toggle-track" aria-hidden="true"></span>
                            </label>
                        </div>
                        </section>
                        <p class="settings-note">{move || t(locale.get(), "browser.filters.hint")}</p>
                        {move || browser_filters_msg.get().map(|(ok, text)| view! {
                            <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                        })}
                        <div class="browser-filter-collections">
                        <section class="settings-card browser-filter-card">
                        <div class="cred-group-heading">
                            <span class="conn-group-label">{move || t(locale.get(), "browser.filters.block")}</span>
                        </div>
                        <div class="browser-filter-add">
                            <input data-testid="browser-block-host"
                                prop:placeholder=move || t(locale.get(), "browser.filters.host_placeholder")
                                aria-label=move || t(locale.get(), "browser.filters.host")
                                prop:value=move || browser_block_host.get()
                                on:input=move |ev| browser_block_host.set(event_target_value(&ev)) />
                            <input data-testid="browser-block-reason"
                                prop:placeholder=move || t(locale.get(), "browser.filters.reason_block_placeholder")
                                aria-label=move || t(locale.get(), "browser.filters.reason")
                                prop:value=move || browser_block_reason.get()
                                on:input=move |ev| browser_block_reason.set(event_target_value(&ev)) />
                            <button type="button" class="settings-add-btn" data-testid="browser-block-add"
                                disabled=move || browser_filters_busy.get() || browser_block_host.get().trim().is_empty()
                                on:click=move |_| {
                                    let host = browser_block_host.get().trim().to_string();
                                    if host.is_empty() { return; }
                                    let reason = browser_block_reason.get().trim().to_string();
                                    let mut next = browser_filters.get();
                                    next.block.retain(|rule| !rule.host.eq_ignore_ascii_case(&host));
                                    next.block.push(BrowserUrlFilterRule { host, reason });
                                    browser_block_host.set(String::new());
                                    browser_block_reason.set(String::new());
                                    save_browser_filters.call(next);
                                }>{move || t(locale.get(), "browser.filters.add")}</button>
                        </div>
                        <div class="settings-list" data-testid="browser-block-list">
                            <For each=move || browser_filters.get().block
                                key=|rule| rule.host.clone()
                                let:rule>
                                {
                                    let host = rule.host.clone();
                                    let reason = rule.reason.clone();
                                    view! {
                                        <div class="settings-list-row">
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">{host.clone()}</span>
                                                {(!reason.is_empty()).then(|| view! {
                                                    <span class="settings-list-sub">{reason.clone()}</span>
                                                })}
                                            </div>
                                            <div class="settings-list-actions">
                                                <button type="button" class="settings-list-remove"
                                                    data-testid="browser-block-remove"
                                                    title=move || t(locale.get(), "browser.filters.remove")
                                                    aria-label=move || t(locale.get(), "browser.filters.remove")
                                                    on:click=move |_| {
                                                        let mut next = browser_filters.get();
                                                        next.block.retain(|rule| rule.host != host);
                                                        save_browser_filters.call(next);
                                                    }>{compose_icon("close")}</button>
                                            </div>
                                        </div>
                                    }
                                }
                            </For>
                            {move || browser_filters.get().block.is_empty().then(|| view! {
                                <div class="settings-list-empty">{t(locale.get(), "browser.filters.block_empty")}</div>
                            })}
                        </div>
                        </section>
                        <section class="settings-card browser-filter-card">
                        <div class="cred-group-heading">
                            <span class="conn-group-label">{move || t(locale.get(), "browser.filters.prefer")}</span>
                        </div>
                        <div class="browser-filter-add">
                            <input data-testid="browser-prefer-host"
                                prop:placeholder=move || t(locale.get(), "browser.filters.host_placeholder")
                                aria-label=move || t(locale.get(), "browser.filters.host")
                                prop:value=move || browser_prefer_host.get()
                                on:input=move |ev| browser_prefer_host.set(event_target_value(&ev)) />
                            <input data-testid="browser-prefer-reason"
                                prop:placeholder=move || t(locale.get(), "browser.filters.reason_prefer_placeholder")
                                aria-label=move || t(locale.get(), "browser.filters.reason")
                                prop:value=move || browser_prefer_reason.get()
                                on:input=move |ev| browser_prefer_reason.set(event_target_value(&ev)) />
                            <button type="button" class="settings-add-btn" data-testid="browser-prefer-add"
                                disabled=move || browser_filters_busy.get() || browser_prefer_host.get().trim().is_empty()
                                on:click=move |_| {
                                    let host = browser_prefer_host.get().trim().to_string();
                                    if host.is_empty() { return; }
                                    let reason = browser_prefer_reason.get().trim().to_string();
                                    let mut next = browser_filters.get();
                                    next.prefer.retain(|rule| !rule.host.eq_ignore_ascii_case(&host));
                                    next.prefer.push(BrowserUrlFilterRule { host, reason });
                                    browser_prefer_host.set(String::new());
                                    browser_prefer_reason.set(String::new());
                                    save_browser_filters.call(next);
                                }>{move || t(locale.get(), "browser.filters.add")}</button>
                        </div>
                        <div class="settings-list" data-testid="browser-prefer-list">
                            <For each=move || browser_filters.get().prefer
                                key=|rule| rule.host.clone()
                                let:rule>
                                {
                                    let host = rule.host.clone();
                                    let reason = rule.reason.clone();
                                    view! {
                                        <div class="settings-list-row">
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">{host.clone()}</span>
                                                {(!reason.is_empty()).then(|| view! {
                                                    <span class="settings-list-sub">{reason.clone()}</span>
                                                })}
                                            </div>
                                            <div class="settings-list-actions">
                                                <button type="button" class="settings-list-remove"
                                                    data-testid="browser-prefer-remove"
                                                    title=move || t(locale.get(), "browser.filters.remove")
                                                    aria-label=move || t(locale.get(), "browser.filters.remove")
                                                    on:click=move |_| {
                                                        let mut next = browser_filters.get();
                                                        next.prefer.retain(|rule| rule.host != host);
                                                        save_browser_filters.call(next);
                                                    }>{compose_icon("close")}</button>
                                            </div>
                                        </div>
                                    }
                                }
                            </For>
                            {move || browser_filters.get().prefer.is_empty().then(|| view! {
                                <div class="settings-list-empty">{t(locale.get(), "browser.filters.prefer_empty")}</div>
                            })}
                        </div>
                        </section>
                        </div>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "skills" && selected_skill.get().is_none() && !skill_store_open.get()).then(|| view! {
                    <div class="settings-pane settings-pane-list skills-pane" data-testid="skills-pane">
                        <div class="skills-toolbar">
                            <input class="settings-search" type="text" inputmode="search"
                                autocomplete="off" autocorrect="off" autocapitalize="none" spellcheck="false"
                                aria-label=move || t(locale.get(), "skills.search_ph")
                                placeholder=move || t(locale.get(), "skills.search_ph")
                                prop:value=move || skills_search.get()
                                on:input=move |ev| skills_search.set(event_target_input(&ev).value()) />
                            <div class="skills-primary-actions">
                                <button type="button" on:click=move |_| { skill_store_github.set(false); skill_store_open.set(true); }>{move || t(locale.get(), "store.browse")}</button>
                                <button type="button" on:click=move |_| { skill_store_github.set(true); skill_store_open.set(true); }>{move || t(locale.get(), "store.github")}</button>
                                <details class="settings-add-menu skill-add-menu">
                                    <summary>{compose_icon("plus")}{move || t(locale.get(), "skills.add")}{compose_icon("chevron-down")}</summary>
                                    <div class="skill-add-panel">
                                        <fieldset class="skill-install-scope" data-testid="skill-install-scope">
                                            <legend>{move || t(locale.get(), "skills.install_location")}</legend>
                                            {["global", "project"].into_iter().map(|scope| view! {
                                                <label class="skill-install-scope-option" data-scope=scope>
                                                    <input type="radio" name="skill-install-scope" value=scope
                                                        prop:checked=move || skill_install_scope.get() == scope
                                                        on:change=move |_| skill_install_scope.set(scope.into()) />
                                                    <span>
                                                        <strong>{move || t(locale.get(), &format!("skills.install_scope.{scope}"))}</strong>
                                                        <small class="skill-install-path">{move || skill_install_locations.get().map(|locations| {
                                                            if scope == "project" { locations.project_dir } else { locations.global_dir }
                                                        })}</small>
                                                    </span>
                                                </label>
                                            }).collect_view()}
                                            {move || (skill_install_scope.get() == "project").then(|| view! {
                                                <p class="skill-install-scope-warning" role="note">{move || t(locale.get(), "skills.install_scope.project_warning")}</p>
                                            })}
                                        </fieldset>
                                        {move || location_error.get().then(|| view! { <p role="alert" class="skill-install-scope-warning">{t(locale.get(), "skills.locations_error")}</p> })}
                                        <button type="button" disabled=move || skill_install_locations.get().is_none() on:click=move |ev| {
                                            close_details_ancestor(&ev);
                                            let scope = skill_install_scope.get_untracked();
                                            spawn_local(async move {
                                                let picked = invoke("pick_skill_source", JsValue::UNDEFINED).await;
                                                if let Some(path) = picked.as_string() {
                                                    install_skill_from.call((path, scope));
                                                }
                                            });
                                        }>{move || t(locale.get(), "skills.add_file")}</button>
                                        <button type="button" disabled=move || skill_install_locations.get().is_none() on:click=move |ev| {
                                            close_details_ancestor(&ev);
                                            let scope = skill_install_scope.get_untracked();
                                            spawn_local(async move {
                                                let picked = invoke("pick_directory", JsValue::UNDEFINED).await;
                                                if let Some(path) = picked.as_string() {
                                                    install_skill_from.call((path, scope));
                                                }
                                            });
                                        }>{move || t(locale.get(), "skills.add_folder")}</button>
                                    </div>
                                </details>
                            </div>
                        </div>
                        <div class="skills-list-controls">
                            <span class="settings-filter">{move || {
                                let q = skills_search.get().trim().to_lowercase();
                                let tag = skill_filter_tag.get();
                                let skills = skills_list.get();
                                let visible = skills.iter().filter(|s| {
                                    skill_matches_filter(s, &tag, &q)
                                }).count();
                                let enabled = skills.iter().filter(|s| s.enabled).count();
                                tf(locale.get(), "skills.summary", &[
                                    ("visible", &visible.to_string()),
                                    ("enabled", &enabled.to_string()),
                                    ("total", &skills.len().to_string()),
                                ])
                            }}</span>
                            <div class="skills-bulk-actions">
                                <button type="button" on:click=move |_| set_visible_skills_enabled.call(true)>
                                    {move || t(locale.get(), "skills.enable_visible")}
                                </button>
                                <button type="button" on:click=move |_| set_visible_skills_enabled.call(false)>
                                    {move || t(locale.get(), "skills.disable_visible")}
                                </button>
                                <button type="button" class="skills-reload" disabled=move || skills_reloading.get() on:click=move |_| reload_skills.call(())>
                                    <span class:skills-loading-icon=move || skills_reloading.get() aria-hidden="true">{compose_icon("refresh")}</span>
                                    {move || t(locale.get(), if skills_reloading.get() { "skills.reloading" } else { "skills.reload" })}
                                </button>
                            </div>
                        </div>
                        <div class="skill-tags-filter">
                            <button class:active=move || skill_filter_tag.get().is_empty()
                                on:click=move |_| skill_filter_tag.set(String::new())>
                                {move || t(locale.get(), "skills.all")}
                            </button>
                            <button class:active=move || skill_filter_tag.get() == "__untagged"
                                on:click=move |_| skill_filter_tag.set("__untagged".into())>
                                {move || t(locale.get(), "skills.untagged")}
                            </button>
                            <button class:active=move || skill_filter_tag.get() == "__enabled"
                                on:click=move |_| skill_filter_tag.set("__enabled".into())>
                                {move || t(locale.get(), "skills.enabled")}
                            </button>
                            <button class:active=move || skill_filter_tag.get() == "__disabled"
                                on:click=move |_| skill_filter_tag.set("__disabled".into())>
                                {move || t(locale.get(), "skills.disabled")}
                            </button>
                            {move || {
                                let tags = skills_list.get().iter()
                                    .flat_map(|s| s.tags.iter().cloned())
                                    .collect::<BTreeSet<_>>()
                                    .into_iter()
                                    .collect::<Vec<_>>();
                                tags.into_iter().map(|tag| {
                                    let active_tag = tag.clone();
                                    let set_tag = tag.clone();
                                    view! {
                                        <button class:active=move || skill_filter_tag.get() == active_tag
                                            on:click=move |_| skill_filter_tag.set(set_tag.clone())>
                                            {tag}
                                        </button>
                                    }
                                }).collect_view()
                            }}
                        </div>
                        <p class="settings-note">{move || t(locale.get(), "settings.auto_saved_new_session")}</p>
                        {move || skills_reloading.get().then(|| view! {
                            <span class="sr-only" role="status">{move || t(locale.get(), "skills.reloading")}</span>
                        })}
                        {move || skills_msg.get().map(|(ok, text)| view! {
                            <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                        })}
                        {move || {
                            let q = skills_search.get().trim().to_lowercase();
                            let tag = skill_filter_tag.get();
                            (!skills_list.get().iter().any(|s| skill_matches_filter(s, &tag, &q))).then(|| view! {
                                <p class="skill-filter-empty">{move || t(locale.get(), "skills.empty")}</p>
                            })
                        }}
                        <div class="settings-list">
                            <For each=move || {
                                let q = skills_search.get().trim().to_lowercase();
                                let tag = skill_filter_tag.get();
                                skills_list.get().into_iter().filter(|s| {
                                    skill_matches_filter(s, &tag, &q)
                                }).collect::<Vec<_>>()
                            } key=|s| format!("{}:{}:{}:{}:{}", s.name, s.enabled, join_tags(&s.tags), s.scope, s.copies.len()) let:s>
                                {
                                    let name_toggle = s.name.clone();
                                    let name_open = s.name.clone();
                                    let enabled = s.enabled;
                                    let managed = s.managed;
                                    let scope_label = t(locale.get(), &format!("skills.scope.{}", s.scope));
                                    let scope_title = if s.scope == "project" {
                                        format!("{}\n{}", s.dir, t(locale.get(), "skills.lifetime.project"))
                                    } else {
                                        s.dir.clone()
                                    };
                                    let copies = s.copies.len();
                                    view! {
                                        <div class="settings-list-row skill-catalog-row" data-skill-name=s.name.clone()>
                                            <button type="button" class="skill-row-open" on:click=move |_| selected_skill.set(Some(name_open.clone()))>
                                                <span class="skill-row-name">{s.name.clone()}</span>
                                                <span class="skill-scope-badge" title=scope_title>{scope_label}</span>
                                                {(copies > 1).then(|| view! {
                                                    <span class="skill-scope-badge skill-copies-badge">{tf(locale.get(), "skills.copies_badge", &[("count", &copies.to_string())])}</span>
                                                })}
                                                <span class="skill-row-tags">{s.tags.into_iter().map(|tag| view! { <span class="skill-tag">{tag}</span> }).collect_view()}</span>
                                                {compose_icon("chevron-right")}
                                            </button>
                                            <div class="settings-list-actions">
                                                {if managed {
                                                    let provider = s.managed_by.unwrap_or_else(|| t(locale.get(), "settings.nav.plugins").to_string());
                                                    view! { <span class="skill-managed-badge">{tf(locale.get(), "skills.managed_by", &[("plugin", &provider)])}</span> }.into_view()
                                                } else {
                                                    view! {
                                                        <label class="toggle">
                                                            <input type="checkbox" aria-label=s.name prop:checked=enabled on:change=move |ev| {
                                                                let n = name_toggle.clone();
                                                                let on = event_target_checked(&ev);
                                                                spawn_local(async move {
                                                                    let arg = to_value(&serde_json::json!({ "name": n, "enabled": on })).unwrap();
                                                                    if let Err(error) = invoke_checked("set_skill_enabled", arg).await { skills_msg.set(Some((false, js_error_text(error)))); }
                                                                    refresh_skills.call(());
                                                                });
                                                            } />
                                                            <span class="toggle-track" aria-hidden="true"></span>
                                                        </label>
                                                    }.into_view()
                                                }}
                                            </div>
                                        </div>
                                    }
                                }
                            </For>
                        </div>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "skills" && skill_store_open.get()).then(|| view! {
                    <crate::skill_store::SkillStore locale=locale skills=skills_list
                        close=Callback::new(move |_| skill_store_open.set(false))
                        refresh_skills=refresh_skills github_first=skill_store_github.get_untracked()
                        external_link_confirm=external_link_confirm />
                })}
                {move || (settings_section.get() == "skills").then(|| selected_skill.get().map(|name| view! {
                    <crate::skill_detail::SkillDetail name=name skills=skills_list locale=locale
                        refresh=refresh_skills save_tags=save_skill_tags delete_confirm=delete_confirm
                        install_locations=skill_install_locations />
                    {move || skills_msg.get().map(|(ok, text)| view! {
                        <div class="settings-status" class:ok=ok class:fail=move || !ok>{text}</div>
                    })}
                }))}
                {move || (settings_section.get() == "credentials").then(|| view! {
                    <div class="settings-pane credentials-pane">
                        <p class="settings-note">{move || t(locale.get(), "cred.desc")}</p>
                        {move || credential_page.get().is_none().then(|| view! {
                            <div class="credential-service-list" data-testid="credential-service-list">
                                {CRED_GROUPS.iter().map(|group| view! {
                                    <button type="button" class="credential-service-entry"
                                        data-credential-service=group.id
                                        on:click=move |_| {
                                            cred_msg.set(None);
                                            credential_page.set(Some(group.id));
                                        }>
                                        <span class="credential-service-main">
                                            <strong>{move || t(locale.get(), group.name_key)}</strong>
                                            <span>{move || t(locale.get(), group.about_key)}</span>
                                        </span>
                                        <span class="credential-service-status">{move || {
                                            let configured = group.fields.iter().filter(|field|
                                                cred_status.get().get(field.id).copied().unwrap_or(false)).count();
                                            if configured == 0 { t(locale.get(), "cred.not_stored").to_string() }
                                            else { format!("{} {}/{}", t(locale.get(), "cred.stored"), configured, group.fields.len()) }
                                        }}</span>
                                        {compose_icon("chevron-right")}
                                    </button>
                                }).collect_view()}
                            </div>
                        })}
                        {move || CRED_GROUPS.iter().filter(|group| Some(group.id) == credential_page.get()).map(|g| {
                            let tooltip_id = format!("cred-help-{}", g.id);
                            let described_by = tooltip_id.clone();
                            view! {
                            <div class="cred-group-heading">
                                <div class="conn-group-label">{move || t(locale.get(), g.name_key)}</div>
                                <span class="cred-help">
                                    <button
                                        type="button"
                                        class="cred-help-trigger"
                                        aria-label=move || format!("{}: {}", t(locale.get(), g.name_key), t(locale.get(), "cred.help.aria"))
                                        aria-describedby=described_by
                                    >{crate::app_support::compose_icon("circle-help")}</button>
                                    <span id=tooltip_id class="cred-help-tooltip" role="tooltip">
                                        <span class="cred-help-section">
                                            <strong>{move || t(locale.get(), "cred.help.what")}</strong>
                                            <span>{move || t(locale.get(), g.about_key)}</span>
                                        </span>
                                        <span class="cred-help-section">
                                            <strong>{move || t(locale.get(), "cred.help.configured")}</strong>
                                            <span>{move || t(locale.get(), g.configured_key)}</span>
                                        </span>
                                        <span class="cred-help-section">
                                            <strong>{move || t(locale.get(), "cred.help.unconfigured")}</strong>
                                            <span>{move || t(locale.get(), g.unconfigured_key)}</span>
                                        </span>
                                    </span>
                                </span>
                            </div>
                            <div class="settings-form-grid">
                                {g.fields.iter().map(|f| {
                                    let id = f.id;
                                    let stored = move || cred_status.get().get(id).copied().unwrap_or(false);
                                    view! {
                                        <label class="span-2" for=format!("credential-field-{id}")>
                                            <span class="cred-field-head">
                                                <span>{move || format!("{} — {}", t(locale.get(), f.label_key),
                                                    if stored() { t(locale.get(), "cred.stored") } else { t(locale.get(), "cred.not_stored") })}</span>
                                                {move || stored().then(|| view! {
                                                    <button type="button" class="linklike" on:click=move |_| {
                                                        spawn_local(async move {
                                                            let arg = to_value(&serde_json::json!({ "id": id, "value": "" })).unwrap();
                                                            match invoke_checked("set_credential", arg).await {
                                                                Ok(_) => {
                                                                    cred_inputs.update(|m| { m.remove(id); });
                                                                    cred_status.update(|m| { m.insert(id.into(), false); });
                                                                    cred_msg.set(Some((true, t(locale.get(), "cred.cleared").into())));
                                                                }
                                                                Err(e) => cred_msg.set(Some((false, localize_backend(locale.get(), &js_error_text(e))))),
                                                            }
                                                        });
                                                    }>{move || t(locale.get(), "cred.clear")}</button>
                                                })}
                                            </span>
                                            <input id=format!("credential-field-{id}") type=if f.secret { "password" } else { "text" }
                                                placeholder=move || if stored() { t(locale.get(), "settings.stored_key").to_string() } else { String::new() }
                                                prop:value=move || cred_inputs.get().get(id).cloned().unwrap_or_default()
                                                on:input=move |ev| { let v = event_target_input(&ev).value(); cred_inputs.update(|m| { m.insert(id.into(), v); }); } />
                                        </label>
                                    }
                                }).collect_view()}
                            </div>
                            <div class="cred-setup-note">
                                <span>{move || t(locale.get(), g.hint_key)}</span>
                                <span class="cred-setup-links">
                                    {g.links.iter().map(|link| {
                                        let url = link.url;
                                        view! {
                                            <button type="button" class="cred-external-link"
                                                on:click=move |_| crate::bindings::open_external_url(url.into())>
                                                <span>{move || t(locale.get(), link.label_key)}</span>
                                                <span aria-hidden="true">{crate::app_support::compose_icon("external-link")}</span>
                                            </button>
                                        }
                                    }).collect_view()}
                                </span>
                            </div>
                        }}).collect_view()}
                        {move || credential_page.get().is_none().then(|| view! {
                        <div class="conn-group-label">{move || t(locale.get(), "cred.custom.name")}</div>
                        <p class="settings-note">{move || t(locale.get(), "cred.custom.hint")}</p>
                        <For
                            each=move || custom_credentials.get()
                            key=|credential| (credential.id.clone(), credential.name.clone())
                            let:credential
                        >
                            {
                                let id = credential.id.clone();
                                let status_id = id.clone();
                                let clear_id = id.clone();
                                let input_id = id.clone();
                                let edit_id = id.clone();
                                let remove_id = id.clone();
                                let initial_present = credential.present;
                                view! {
                                    <div class="custom-credential-card" data-custom-credential=credential.env_var.clone()>
                                        <div class="custom-credential-head">
                                            <div class="custom-credential-meta">
                                                <strong>{credential.name.clone()}</strong>
                                                <code>{credential.env_var.clone()}</code>
                                                <span>{move || if cred_status.get().get(&status_id).copied().unwrap_or(initial_present) {
                                                    t(locale.get(), "cred.stored")
                                                } else {
                                                    t(locale.get(), "cred.not_stored")
                                                }}</span>
                                            </div>
                                            <div class="custom-credential-actions">
                                                {move || cred_status.get().get(&clear_id).copied().unwrap_or(initial_present).then(|| {
                                                    let id = clear_id.clone();
                                                    view! {
                                                        <button type="button" class="linklike" on:click=move |_| {
                                                            let id = id.clone();
                                                            spawn_local(async move {
                                                                let arg = to_value(&serde_json::json!({ "id": id.clone(), "value": "" })).unwrap();
                                                                match invoke_checked("set_credential", arg).await {
                                                                    Ok(_) => {
                                                                        cred_inputs.update(|values| { values.remove(&id); });
                                                                        cred_status.update(|status| { status.insert(id, false); });
                                                                        cred_msg.set(Some((true, t(locale.get(), "cred.cleared").into())));
                                                                    }
                                                                    Err(error) => cred_msg.set(Some((false,
                                                                        localize_backend(locale.get(), &js_error_text(error))))),
                                                                }
                                                            });
                                                        }>{move || t(locale.get(), "cred.clear")}</button>
                                                    }
                                                })}
                                                <button type="button" class="linklike danger" on:click=move |_| {
                                                    let id = remove_id.clone();
                                                    spawn_local(async move {
                                                        let arg = to_value(&serde_json::json!({ "id": id.clone() })).unwrap();
                                                        match invoke_checked("remove_custom_credential", arg).await {
                                                            Ok(_) => {
                                                                custom_credentials.update(|items| items.retain(|item| item.id != id));
                                                                cred_inputs.update(|values| { values.remove(&id); });
                                                                cred_status.update(|status| { status.remove(&id); });
                                                                cred_msg.set(Some((true, t(locale.get(), "cred.custom.removed").into())));
                                                            }
                                                            Err(error) => cred_msg.set(Some((false,
                                                                localize_backend(locale.get(), &js_error_text(error))))),
                                                        }
                                                    });
                                                }>{move || t(locale.get(), "specialists.remove")}</button>
                                            </div>
                                        </div>
                                        <input type="password"
                                            placeholder=move || if cred_status.get().get(&input_id).copied().unwrap_or(initial_present) {
                                                t(locale.get(), "settings.stored_key").to_string()
                                            } else {
                                                t(locale.get(), "cred.custom.value_placeholder").to_string()
                                            }
                                            prop:value=move || cred_inputs.get().get(&id).cloned().unwrap_or_default()
                                            on:input=move |event| {
                                                let value = event_target_input(&event).value();
                                                cred_inputs.update(|values| { values.insert(edit_id.clone(), value); });
                                            } />
                                    </div>
                                }
                            }
                        </For>
                        <div class="settings-sync-block custom-credential-add">
                            <h3>{move || t(locale.get(), "cred.custom.add")}</h3>
                            <div class="settings-form-grid">
                                <label>
                                    <span>{move || t(locale.get(), "cred.custom.service_name")}</span>
                                    <input type="text"
                                        placeholder=move || t(locale.get(), "cred.custom.service_placeholder")
                                        prop:value=move || custom_cred_name.get()
                                        on:input=move |event| custom_cred_name.set(event_target_input(&event).value()) />
                                </label>
                                <label>
                                    <span>{move || t(locale.get(), "cred.custom.env_var")}</span>
                                    <input type="text" class="mono"
                                        placeholder="METASO_API_KEY"
                                        prop:value=move || custom_cred_env.get()
                                        on:input=move |event| custom_cred_env.set(event_target_input(&event).value()) />
                                </label>
                                <label class="span-2">
                                    <span>{move || t(locale.get(), "cred.custom.value")}</span>
                                    <input type="password"
                                        placeholder=move || t(locale.get(), "cred.custom.value_placeholder")
                                        prop:value=move || custom_cred_value.get()
                                        on:input=move |event| custom_cred_value.set(event_target_input(&event).value()) />
                                </label>
                            </div>
                            <p class="settings-field-hint">{move || t(locale.get(), "cred.custom.env_hint")}</p>
                            <div class="row">
                                <button type="button" class="settings-add-btn"
                                    disabled=move || custom_cred_busy.get()
                                        || custom_cred_name.get().trim().is_empty()
                                        || custom_cred_env.get().trim().is_empty()
                                        || custom_cred_value.get().trim().is_empty()
                                    on:click=move |_| {
                                        if custom_cred_busy.get_untracked() { return; }
                                        let name = custom_cred_name.get_untracked();
                                        let env_var = custom_cred_env.get_untracked();
                                        let value = custom_cred_value.get_untracked();
                                        custom_cred_busy.set(true);
                                        spawn_local(async move {
                                            let arg = to_value(&serde_json::json!({
                                                "name": name,
                                                "envVar": env_var,
                                                "value": value,
                                            })).unwrap();
                                            match invoke_checked("add_custom_credential", arg).await {
                                                Ok(value) => match serde_wasm_bindgen::from_value::<CustomCredentialStatus>(value) {
                                                    Ok(credential) => {
                                                        cred_status.update(|status| {
                                                            status.insert(credential.id.clone(), credential.present);
                                                        });
                                                        custom_credentials.update(|items| {
                                                            // Backend upserts by env var, so replace a matching row instead of duplicating it.
                                                            match items.iter_mut().find(|item| item.id == credential.id) {
                                                                Some(existing) => *existing = credential,
                                                                None => items.push(credential),
                                                            }
                                                        });
                                                        custom_cred_name.set(String::new());
                                                        custom_cred_env.set(String::new());
                                                        custom_cred_value.set(String::new());
                                                        cred_msg.set(Some((true, t(locale.get(), "cred.custom.added").into())));
                                                    }
                                                    Err(error) => cred_msg.set(Some((false, error.to_string()))),
                                                },
                                                Err(error) => cred_msg.set(Some((false,
                                                    localize_backend(locale.get(), &js_error_text(error))))),
                                            }
                                            custom_cred_busy.set(false);
                                        });
                                    }>{move || if custom_cred_busy.get() {
                                        t(locale.get(), "cred.custom.adding")
                                    } else {
                                        t(locale.get(), "cred.custom.add")
                                    }}</button>
                            </div>
                        </div>
                        })}
                        {move || cred_msg.get().map(|(ok, text)| view! {
                            <div class="settings-status" class:ok=move || ok class:fail=move || !ok>{text}</div>
                        })}
                        <div class="row settings-footer">
                            {move || credential_page.get().is_some().then(|| view! {
                                <button type="button" disabled=move || credential_saving.get()
                                    on:click=move |_| close_settings_subpage.call(())>{move || t(locale.get(), "settings.cancel")}</button>
                            })}
                            <button type="button" class="primary" disabled=move || credential_saving.get()
                                on:click=move |_| {
                                let selected = credential_page.get_untracked();
                                let edits: Vec<(String, String)> = cred_inputs.get().into_iter()
                                    .filter(|(id, value)| !value.trim().is_empty() && match selected {
                                        Some(selected) => CRED_GROUPS.iter().find(|group| group.id == selected)
                                            .is_some_and(|group| group.fields.iter().any(|field| field.id == id)),
                                        None => custom_credentials.get_untracked().iter().any(|credential| credential.id == *id),
                                    }).collect();
                                if edits.is_empty() { return; }
                                credential_saving.set(true);
                                spawn_local(async move {
                                    let mut ok_all = true;
                                    for (id, value) in edits {
                                        let arg = to_value(&serde_json::json!({ "id": id, "value": value })).unwrap();
                                        if let Err(e) = invoke_checked("set_credential", arg).await {
                                            ok_all = false;
                                            cred_msg.set(Some((false, localize_backend(locale.get(), &js_error_text(e)))));
                                            break;
                                        }
                                    }
                                    if ok_all {
                                        cred_inputs.update(|inputs| inputs.retain(|id, _| match selected {
                                            Some(selected) => !CRED_GROUPS.iter().find(|group| group.id == selected)
                                                .is_some_and(|group| group.fields.iter().any(|field| field.id == id)),
                                            None => !custom_credentials.get_untracked().iter().any(|credential| credential.id == *id),
                                        }));
                                        cred_msg.set(Some((true, t(locale.get(), "cred.saved").into())));
                                    }
                                    let v = invoke("credential_status", JsValue::UNDEFINED).await;
                                    if let Ok(pairs) = serde_wasm_bindgen::from_value::<Vec<(String, bool)>>(v) {
                                        cred_status.set(pairs.into_iter().collect());
                                    }
                                    credential_saving.set(false);
                                });
                            }>{move || t(locale.get(), "settings.save")}</button>
                        </div>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "channels").then(|| view! {
                    <div class="settings-pane remote-settings-pane" data-testid="remote-settings-pane">
                        <div class="remote-settings-grid" class:remote-settings-detail=move || channels_open.get().is_some()>
                        {move || channels_open.get().is_none().then(|| view! {
                            <section class="settings-card settings-sync-block" data-testid="project-sync-card">
                                <h3>{move || t(locale.get(), "settings.sync.title")}</h3>
                                <p class="settings-field-hint">{move || t(locale.get(), "settings.sync.hint")}</p>
                                <label>{move || t(locale.get(), "settings.sync.backend")}
                                    <select data-testid="sync-backend"
                                        prop:value=move || settings.get().sync_backend
                                        on:change=move |ev| {
                                            settings.update(|current| current.sync_backend = dom_value(&ev));
                                            autosave_settings.call(());
                                        }>
                                        <option value="relay">{move || t(locale.get(), "settings.sync.relay")}</option>
                                        <option value="folder">{move || t(locale.get(), "settings.sync.folder")}</option>
                                    </select>
                                </label>
                                {move || if settings.get().sync_backend == "folder" {
                                    view! {
                                        <label>{move || t(locale.get(), "settings.sync.folder_path")}
                                            <div class="settings-path-row">
                                                <input class="settings-path-input" data-testid="sync-folder"
                                                    prop:value=move || settings.get().sync_folder
                                                    on:input=move |ev| settings.update(|current| current.sync_folder = event_target_input(&ev).value())
                                                    on:change=move |_| autosave_settings.call(()) />
                                                <button type="button" class="settings-add-btn" data-testid="sync-choose-folder"
                                                    on:click=choose_sync_folder>
                                                    {move || t(locale.get(), "projects.choose_dir")}
                                                </button>
                                            </div>
                                            <span class="settings-field-hint">{move || t(locale.get(), "settings.sync.folder_hint")}</span>
                                        </label>
                                    }.into_view()
                                } else {
                                    view! {
                                        <label>{move || t(locale.get(), "settings.sync.relay_url")}
                                            <input data-testid="sync-relay-url" type="url"
                                                prop:value=move || settings.get().sync_relay_url
                                                placeholder="https://sync.example.com"
                                                on:input=move |ev| settings.update(|current| current.sync_relay_url = event_target_input(&ev).value())
                                                    on:change=move |_| autosave_settings.call(()) />
                                        </label>
                                        <label>{move || t(locale.get(), "settings.sync.relay_token")}
                                            <input data-testid="sync-relay-token" type="password"
                                                prop:value=move || settings.get().sync_relay_token
                                                placeholder=move || if settings.get().has_sync_relay_token {
                                                    t(locale.get(), "settings.key_stored")
                                                } else {
                                                    t(locale.get(), "settings.sync.token_placeholder")
                                                }
                                                on:input=move |ev| settings.update(|current| current.sync_relay_token = event_target_input(&ev).value())
                                                    on:change=move |_| autosave_settings.call(()) />
                                            <span class="settings-field-hint">{move || t(locale.get(), "settings.sync.relay_hint")}</span>
                                        </label>
                                    }.into_view()
                                }}
                                {autosave_status(settings_message)}
                                <p class="settings-field-hint">
                                    {move || t(locale.get(), "settings.sync.join_hint")}
                                </p>
                                <div class="row settings-sync-actions">
                                    <button type="button" on:click=open_sync_guide>
                                        {compose_icon("doc")}
                                        <span>{move || t(locale.get(), "projects.sync.guide")}</span>
                                    </button>
                                    <button type="button" class="secondary"
                                        on:click=move |_| {
                                            join_error.set(None);
                                            joining.set(true);
                                        }>
                                        {compose_icon("link")}
                                        <span>{move || t(locale.get(), "projects.sync.join")}</span>
                                    </button>
                                </div>
                            </section>
                        })}
                        <crate::channels_view::ChannelsPane locale=locale open=channels_open
                            on_open_project=Callback::new(move |id: String| {
                                show_settings.set(false);
                                open_project.call(id);
                            })
                            on_sync_settings_changed=sync_settings_changed/>
                        </div>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "permissions").then(|| view! {
                    <div class="settings-pane settings-pane-list permissions-pane">
                        <div class="settings-toolbar settings-toolbar-end">
                            <span class="settings-filter">{move || {
                                format!("{} ({})", t(locale.get(), "settings.nav.permissions"), approval_grants.get().len())
                            }}</span>
                            <button type="button" class="settings-add-btn"
                                disabled=move || approval_grants.get().is_empty()
                                on:click=move |_| {
                                    spawn_local(async move {
                                        let _ = invoke_checked("revoke_all_approval_grants", JsValue::UNDEFINED).await;
                                        refresh_approval_grants.call(());
                                    });
                                }>{move || t(locale.get(), "permissions.revoke_all")}</button>
                        </div>
                        <ProjectApprovalSettings locale=locale connectors=connectors />
                        <p class="settings-note">{move || t(locale.get(), "permissions.note")}</p>
                        {move || approval_grants.get().is_empty().then(|| view! {
                            <div class="settings-status">{move || t(locale.get(), "permissions.empty")}</div>
                        })}
                        <div class="settings-list">
                            {move || approval_grants.get().into_iter().map(|row| {
                                let scope_label = match row.scope.as_str() {
                                    "session" => "permissions.scope.session",
                                    "project" => "permissions.scope.project",
                                    "global" => "permissions.scope.global",
                                    _ => "approval.scope.once",
                                };
                                let subtitle = format!("{} - {}", row.kind, row.target);
                                let scope = row.scope.clone();
                                let kind = row.kind.clone();
                                let target = row.target.clone();
                                let session_id = row.session_id.clone();
                                let project_id = row.project_id.clone();
                                view! {
                                    <div class="settings-list-row">
                                        <div class="settings-list-main">
                                            <span class="settings-list-title">{row.label}</span>
                                            <span class="settings-list-sub">{subtitle}</span>
                                        </div>
                                        <div class="settings-list-actions">
                                            <span class="badge">{move || t(locale.get(), scope_label)}</span>
                                            <button class="settings-list-remove" type="button"
                                                title=move || t(locale.get(), "permissions.revoke")
                                                on:click=move |_| {
                                                    let scope = scope.clone();
                                                    let kind = kind.clone();
                                                    let target = target.clone();
                                                    let session_id = session_id.clone();
                                                    let project_id = project_id.clone();
                                                    spawn_local(async move {
                                                        let arg = to_value(&serde_json::json!({
                                                            "scope": scope,
                                                            "kind": kind,
                                                            "target": target,
                                                            "sessionId": session_id,
                                                            "projectId": project_id,
                                                        })).unwrap();
                                                        let _ = invoke_checked("revoke_approval_grant", arg).await;
                                                        refresh_approval_grants.call(());
                                                    });
                                                }>{compose_icon("close")}</button>
                                        </div>
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                }.into_view())}
                {move || (settings_section.get() == "connections").then(|| {
                    if conn_form_open.get() {
                        view! {
                            <div class="settings-pane settings-pane-subpage">
                                <div class="conn-form">
                                    <label>{move || t(locale.get(),"conn.name")}
                                        <input prop:value=move || conn_form.get().map(|f| f.name.clone()).unwrap_or_default()
                                            disabled=move || oauth_authorizing.get()
                                            on:input=move |ev| conn_form.update(|o| if let Some(o)=o { o.name = event_target_input(&ev).value(); }) /></label>
                                    <label>{move || t(locale.get(),"conn.kind")}
                                        <select prop:value=move || conn_form.get().map(|f| f.kind.clone()).unwrap_or_else(|| "stdio".into())
                                            disabled=move || oauth_authorizing.get()
                                            on:change=move |ev| {
                                                let kind = dom_value(&ev);
                                                conn_form.update(|form| if let Some(form) = form {
                                                    form.kind = kind;
                                                });
                                            }>
                                            <option value="stdio">{move || t(locale.get(),"conn.kind.stdio")}</option>
                                            <option value="http">{move || t(locale.get(),"conn.kind.http")}</option>
                                        </select></label>
                                    {move || (conn_form_kind.get() == "stdio").then(|| view!{
                                        <label>{move || t(locale.get(),"conn.command")}
                                            <input prop:value=move || conn_form.get().map(|f| f.command.clone()).unwrap_or_default()
                                                on:input=move |ev| conn_form.update(|o| if let Some(o)=o { o.command = event_target_input(&ev).value(); }) /></label>
                                        <label>{move || t(locale.get(),"conn.args")}
                                            <input placeholder="arg1 arg2" prop:value=move || conn_form.get().map(|f| f.args.clone()).unwrap_or_default()
                                                on:input=move |ev| conn_form.update(|o| if let Some(o)=o { o.args = event_target_input(&ev).value(); }) /></label>
                                        <div class="conn-secret-fields">
                                            <span class="conn-secret-label">{move || t(locale.get(),"conn.env")}</span>
                                            <ConnSecretRows conn_form=conn_form kind=ConnSecretKind::Env disabled=oauth_authorizing />
                                            <button type="button" class="settings-add-btn conn-secret-add"
                                                on:click=move |_| conn_form.update(|o| if let Some(o)=o {
                                                    o.env.push(blank_conn_secret_field());
                                                })>
                                                {compose_icon("plus")}
                                                <span>{move || t(locale.get(), "conn.secret_add_env")}</span>
                                            </button>
                                            <p class="hint">{move || t(locale.get(), "conn.secret_hint")}</p>
                                        </div>
                                    })}
                                    {move || (conn_form_kind.get() == "http").then(|| view!{
                                        <label>{move || t(locale.get(),"conn.url")}
                                            <input placeholder="https://host/mcp" prop:value=move || conn_form.get().map(|f| f.url.clone()).unwrap_or_default()
                                                disabled=move || oauth_authorizing.get()
                                                on:input=move |ev| conn_form.update(|o| if let Some(o)=o { o.url = event_target_input(&ev).value(); }) /></label>
                                        <label>{move || t(locale.get(),"conn.auth")}
                                            <select prop:value=move || conn_form.get().map(|f| f.auth.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| "none".into())
                                                disabled=move || oauth_authorizing.get()
                                                on:change=move |ev| {
                                                    let auth = dom_value(&ev);
                                                    conn_form.update(|form| if let Some(form) = form { form.auth = auth; });
                                                }>
                                                <option value="none">{move || t(locale.get(),"conn.auth.none")}</option>
                                                <option value="oauth">{move || t(locale.get(),"conn.auth.oauth")}</option>
                                            </select>
                                        </label>
                                        <div class="conn-secret-fields">
                                            <span class="conn-secret-label">{move || t(locale.get(),"conn.headers")}</span>
                                            <ConnSecretRows conn_form=conn_form kind=ConnSecretKind::Headers disabled=oauth_authorizing />
                                            <button type="button" class="settings-add-btn conn-secret-add"
                                                disabled=move || oauth_authorizing.get()
                                                on:click=move |_| conn_form.update(|o| if let Some(o)=o {
                                                    o.headers.push(blank_conn_secret_field());
                                                })>
                                                {compose_icon("plus")}
                                                <span>{move || t(locale.get(), "conn.secret_add_header")}</span>
                                            </button>
                                            <p class="hint">{move || t(locale.get(), "conn.secret_hint")}</p>
                                        </div>
                                    })}
                                    {move || (conn_form_kind.get() == "http"
                                        && conn_form.get().is_some_and(|form| form.auth == "oauth")).then(|| view!{
                                        <p class="settings-note">{move || t(locale.get(), "conn.oauth.desc")}</p>
                                    })}
                                    <ProxyRouteField
                                        value=Signal::derive(move || conn_form.with(|form| form.as_ref().map(|form| form.proxy_url.clone()).unwrap_or_default()))
                                        custom=Signal::derive(move || conn_form.with(|form| form.as_ref().is_some_and(|form| form.proxy_custom)))
                                        on_change=Callback::new(move |(value, custom): (String, bool)| conn_form.update(|form| if let Some(form) = form {
                                            form.proxy_url = value;
                                            form.proxy_custom = custom;
                                        }))
                                        category="network.mcp"
                                        hint="conn.proxy_hint"
                                        test_id="conn-proxy"
                                        disabled=oauth_authorizing />
                                    {move || if conn_testing.get() {
                                        view! {
                                            <div class="settings-status pending" data-testid="conn-test-status"
                                                role="status" aria-live="polite">
                                                <span class="conn-test-spinner" aria-hidden="true"></span>
                                                {move || t(
                                                    locale.get(),
                                                    if oauth_authorizing.get() {
                                                        "conn.oauth.waiting"
                                                    } else {
                                                        "conn.testing_status"
                                                    },
                                                )}
                                            </div>
                                        }.into_view()
                                    } else {
                                        conn_test_msg.get().map(|(ok, msg)| view! {
                                            <div class="settings-status" class:ok=ok class:fail=!ok
                                                data-testid="conn-test-status">{msg}</div>
                                        }).into_view()
                                    }}
                                    <div class="row settings-footer">
                                        <button type="button" data-testid="conn-test"
                                            disabled=move || conn_testing.get() || oauth_authorizing.get()
                                            attr:aria-busy=move || if conn_testing.get() { "true" } else { "false" }
                                            on:click=move |_| {
                                                if conn_testing.get() || oauth_authorizing.get() {
                                                    return;
                                                }
                                                let f = conn_form.get().unwrap_or_default();
                                                if let Some(key) = route_error(&f.proxy_url, f.proxy_custom) {
                                                    conn_test_msg.set(Some((false, t(locale.get(), key).into())));
                                                    return;
                                                }
                                                conn_testing.set(true);
                                                conn_test_msg.set(None);
                                                conn_test_seq.update(|n| *n += 1);
                                                let seq = conn_test_seq.get_untracked();
                                                let oauth = f.kind == "http" && f.auth == "oauth";
                                                if oauth {
                                                    oauth_authorizing.set(true);
                                                }
                                                spawn_local(async move {
                                                    let conn = build_conn_json(&f, false);
                                                    let command = if oauth {
                                                        "test_oauth_mcp_connection"
                                                    } else {
                                                        "test_mcp_connection"
                                                    };
                                                    let outcome = invoke_checked(
                                                        command,
                                                        to_value(&serde_json::json!({"conn": conn})).unwrap(),
                                                    )
                                                    .await;
                                                    if conn_test_seq.get_untracked() != seq {
                                                        return;
                                                    }
                                                    match outcome {
                                                        Ok(v) => match serde_wasm_bindgen::from_value::<Vec<ConnectorTool>>(v) {
                                                            Ok(tools) => {
                                                                let n = tools.len();
                                                                if let Some(id) = f.id.clone() {
                                                                    custom_conn_tools.update(|m| { m.insert(id, tools); });
                                                                }
                                                                conn_test_msg.set(Some((true, format!("OK — {n} tools"))));
                                                            }
                                                            Err(e) => conn_test_msg.set(Some((false, e.to_string()))),
                                                        },
                                                        Err(e) => conn_test_msg.set(Some((false, js_error_text(e)))),
                                                    }
                                                    conn_testing.set(false);
                                                    if oauth {
                                                        oauth_authorizing.set(false);
                                                    }
                                                });
                                            }>
                                            {move || t(
                                                locale.get(),
                                                if conn_testing.get() { "conn.testing" } else { "conn.test" },
                                            )}
                                        </button>
                                        <button type="button"
                                            on:click=move |_| {
                                                if oauth_authorizing.get() {
                                                    spawn_local(async move {
                                                        let _ = invoke_checked("cancel_oauth_authorization", JsValue::UNDEFINED).await;
                                                    });
                                                }
                                                conn_test_seq.update(|n| *n += 1);
                                                conn_testing.set(false);
                                                oauth_authorizing.set(false);
                                                close_settings_subpage.call(());
                                            }>{move || t(locale.get(),"settings.cancel")}</button>
                                        <button type="button" class="primary" on:click=move |_| {
                                            if conn_testing.get() || oauth_authorizing.get() {
                                                return;
                                            }
                                            let f = conn_form.get().unwrap_or_default();
                                            if let Some(key) = route_error(&f.proxy_url, f.proxy_custom) {
                                                conn_test_msg.set(Some((false, t(locale.get(), key).into())));
                                                return;
                                            }
                                            spawn_local(async move {
                                                if f.kind == "http" && f.auth == "oauth" {
                                                    oauth_authorizing.set(true);
                                                    conn_test_msg.set(Some((true, t(locale.get(), "conn.oauth.waiting").into())));
                                                    let conn = build_conn_json(&f, true);
                                                    let args = to_value(&serde_json::json!({ "conn": conn })).unwrap();
                                                    match invoke_checked("authorize_http_connection", args).await {
                                                        Ok(_) => {
                                                            conn_form.set(None);
                                                            conn_test_msg.set(None);
                                                            refresh_conns.call(());
                                                        }
                                                        Err(error) => {
                                                            conn_test_msg.set(Some((false, js_error_text(error))));
                                                        }
                                                    }
                                                    oauth_authorizing.set(false);
                                                    return;
                                                }
                                                let editing = f.id.is_some();
                                                let conn = build_conn_json(&f, true);
                                                let cmd = if editing { "update_mcp_connection" } else { "add_mcp_connection" };
                                                match invoke_checked(cmd, to_value(&serde_json::json!({"conn": conn})).unwrap()).await {
                                                    Ok(_) => { conn_form.set(None); conn_test_msg.set(None); refresh_conns.call(()); }
                                                    Err(error) => conn_test_msg.set(Some((false, js_error_text(error)))),
                                                }
                                            });
                                        } disabled=move || conn_testing.get() || oauth_authorizing.get()>
                                            {move || t(locale.get(), "settings.save")}
                                        </button>
                                    </div>
                                </div>
                            </div>
                        }.into_view()
                    } else if open_conn_key.get().is_some() {
                        // Level 2 — connector detail. Bundled connectors have static approval controls;
                        // custom MCP tools are discovered on demand.
                        view! {
                            <div class="settings-pane settings-pane-subpage connector-detail" data-testid="connector-detail">
                                {move || {
                                    let key = open_conn_key.get();
                                    let conn = key.and_then(|k| connectors.get().and_then(|v| v.connectors.into_iter().find(|c| c.key == k)));
                                    conn.map(|c| {
                                        let is_custom = c.kind == "custom";
                                        let connector_key = c.key.clone();
                                        let key_enabled = c.key.clone();
                                        let description = if locale.get() == Locale::Zh && !c.description_zh.is_empty() {
                                            c.description_zh.clone()
                                        } else { c.description.clone() };
                                        let skip_on = c.skip_approvals;
                                        let key_skip = c.key.clone();
                                        let service = c.subtitle.clone();
                                        let enabled = c.enabled;
                                        let transport = c.transport.clone();
                                        let auth = c.auth.clone();
                                        let tools = if is_custom {
                                            custom_conn_tools.get().get(&c.key).cloned().unwrap_or_default()
                                        } else {
                                            c.tools.clone()
                                        };
                                        let loading = is_custom && custom_conn_tools_loading.get().contains(&c.key);
                                        let error = if is_custom {
                                            custom_conn_tool_errors.get().get(&c.key).cloned()
                                        } else {
                                            None
                                        };
                                        let has_error = error.is_some();
                                        view! {
                                            <div class="conn-detail-heading">
                                                <div class="conn-detail-title">{compose_icon("grid")}<h2>{c.name.clone()}</h2>
                                                    <span class="badge">{move || t(locale.get(), if is_custom { "conn.custom_badge" } else { "conn.bundled_badge" })}</span>
                                                </div>
                                                <label class="toggle">
                                                    <input type="checkbox" aria-label=move || t(locale.get(), "conn.enabled_toggle") prop:checked=enabled on:change=move |ev| {
                                                        let key = key_enabled.clone();
                                                        let enabled = event_target_checked(&ev);
                                                        spawn_local(async move {
                                                            let args = if is_custom { serde_json::json!({"id": key, "enabled": enabled}) } else { serde_json::json!({"key": key, "enabled": enabled}) };
                                                            let command = if is_custom { "set_mcp_connection_enabled" } else { "set_connector_enabled" };
                                                            let _ = invoke_checked(command, to_value(&args).unwrap()).await;
                                                            refresh_conns.call(());
                                                        });
                                                    } />
                                                    <span class="toggle-track" aria-hidden="true"></span>
                                                </label>
                                            </div>
                                            {(!description.is_empty()).then(|| view! { <p class="conn-introduction">{description}</p> })}
                                            <p class="settings-note">{move || t(locale.get(), "settings.applies_new_session")}</p>
                                            {is_custom.then(|| view! {
                                                <div class="settings-list">
                                                    <div class="settings-list-row">
                                                        <div class="settings-list-main">
                                                            <span class="settings-list-title">{move || t(locale.get(), "conn.service")}</span>
                                                            <span class="settings-list-sub">{service}</span>
                                                        </div>
                                                    </div>
                                                    <div class="settings-list-row">
                                                        <div class="settings-list-main">
                                                            <span class="settings-list-title">{move || t(locale.get(), "conn.status")}</span>
                                                            <span class="settings-list-sub">{move || t(locale.get(), if enabled {
                                                                "conn.status.enabled"
                                                            } else {
                                                                "conn.status.disabled"
                                                            })}</span>
                                                        </div>
                                                    </div>
                                                    {(transport == "http").then(|| view! {
                                                        <div class="settings-list-row">
                                                            <div class="settings-list-main">
                                                                <span class="settings-list-title">{move || t(locale.get(), "conn.auth")}</span>
                                                                <span class="settings-list-sub">{move || t(locale.get(), if auth == "oauth" {
                                                                    "conn.auth.oauth"
                                                                } else {
                                                                    "conn.auth.none"
                                                                })}</span>
                                                            </div>
                                                        </div>
                                                    })}
                                                </div>
                                            })}
                                            {(!is_custom).then(|| view! {
                                                <div class="settings-list">
                                                    <div class="settings-list-row">
                                                        <div class="settings-list-main">
                                                            <span class="settings-list-title">{move || t(locale.get(), "conn.skip_approvals")}</span>
                                                            <span class="settings-list-sub">{move || t(locale.get(), "conn.skip_approvals.desc")}</span>
                                                        </div>
                                                        <label class="toggle">
                                                            <input type="checkbox" prop:checked=skip_on on:change=move |ev| {
                                                                let key = key_skip.clone();
                                                                let on = event_target_checked(&ev);
                                                                spawn_local(async move {
                                                                    let arg = to_value(&serde_json::json!({ "key": key, "enabled": on })).unwrap();
                                                                    let _ = invoke_checked("set_connector_skip_approvals", arg).await;
                                                                    refresh_conns.call(());
                                                                });
                                                            } />
                                                            <span class="toggle-track" aria-hidden="true"></span>
                                                        </label>
                                                    </div>
                                                </div>
                                            })}
                                            <div class="conn-group-label">{move || t(locale.get(), "conn.tools")}</div>
                                            {loading.then(|| view! {
                                                <div class="settings-status">{move || t(locale.get(), "conn.tools_loading")}</div>
                                            })}
                                            {error.map(|msg| view! {
                                                <div class="settings-status fail">{move || tf(locale.get(), "conn.tools_failed", &[("msg", &msg)])}</div>
                                            })}
                                            {(!loading && !has_error && tools.is_empty()).then(|| view! {
                                                <div class="settings-status">{move || t(locale.get(), "conn.no_tools")}</div>
                                            })}
                                            <p class="hint conn-tools-hint">{move || t(locale.get(), "conn.tools_hint")}</p>
                                            <div class="settings-list conn-tools-list">
                                                {tools.iter().map(|tool| {
                                                    let name = tool.name.clone();
                                                    let mode = tool.mode.clone();
                                                    let tool_key = (connector_key.clone(), name.clone());
                                                    let key_read = tool_key.clone();
                                                    let key_toggle = tool_key.clone();
                                                    let key_body = tool_key.clone();
                                                    let documentation = tool.clone();
                                                    let seg = |m: &'static str, icon: &'static str, key: &'static str| {
                                                        let name2 = name.clone();
                                                        let active = mode.as_str() == m;
                                                        view! {
                                                            <button type="button" class=format!("approval-btn approval-{m}") class:active=active
                                                                disabled=skip_on aria-pressed=active.to_string()
                                                                title=move || t(locale.get(), key) aria-label=move || t(locale.get(), key)
                                                                on:click=move |_| {
                                                                    let name = name2.clone();
                                                                    spawn_local(async move {
                                                                        let arg = to_value(&serde_json::json!({ "tool": name, "mode": m })).unwrap();
                                                                        let _ = invoke_checked("set_tool_approval", arg).await;
                                                                        refresh_conns.call(());
                                                                    });
                                                                }>{compose_icon(icon)}</button>
                                                        }
                                                    };
                                                    view! {
                                                        <div class="conn-tool" data-tool=tool.name.clone()>
                                                            <div class="conn-tool-row">
                                                                <button type="button" class="conn-tool-disclosure"
                                                                    aria-expanded=move || expanded_connector_tools.with(|open| open.contains(&key_read)).to_string()
                                                                    on:click=move |_| expanded_connector_tools.update(|open| {
                                                                        if !open.remove(&key_toggle) { open.insert(key_toggle.clone()); }
                                                                    })>
                                                                    {compose_icon("chevron-right")}<span>{tool.name.clone()}</span>
                                                                </button>
                                                                {(!is_custom).then(|| view! {
                                                                    <div class="approval-seg" class:disabled=skip_on>
                                                                        {seg("allow", "check", "conn.approval.allow")}
                                                                        {seg("ask", "hand", "conn.approval.ask")}
                                                                        {seg("deny", "ban", "conn.approval.deny")}
                                                                    </div>
                                                                })}
                                                            </div>
                                                            {move || expanded_connector_tools.with(|open| open.contains(&key_body)).then(|| view! {
                                                                <ConnectorToolDocumentation locale=locale tool=documentation.clone() />
                                                            })}
                                                        </div>
                                                    }
                                                }).collect_view()}
                                            </div>
                                            {(!c.maintainer.is_empty() || !c.links.is_empty()).then(|| view! {
                                                <section class="conn-source-details" data-testid="connector-source-details">
                                                    <h3>{move || t(locale.get(), "conn.details")}</h3>
                                                    {(!c.maintainer.is_empty()).then(|| view! {
                                                        <dl><dt>{move || t(locale.get(), "conn.maintainer")}</dt><dd>{c.maintainer.clone()}</dd></dl>
                                                    })}
                                                    {(!c.links.is_empty()).then(|| view! {
                                                        <h4>{move || t(locale.get(), "conn.sources")}</h4>
                                                        <ul>{c.links.iter().filter(|link| link.url.starts_with("https://") || link.url.starts_with("http://")).map(|link| {
                                                            let url = link.url.clone();
                                                            view! { <li><a href=link.url.clone() target="_blank" rel="noopener noreferrer" on:click=move |ev| {
                                                                ev.prevent_default(); open_external_url(url.clone());
                                                            }>{link.label.clone()}{compose_icon("link")}</a></li> }
                                                        }).collect_view()}</ul>
                                                    })}
                                                </section>
                                            })}
                                        }
                                    })
                                }}
                            </div>
                        }.into_view()
                    } else {
                        view! {
                    <div class="settings-pane settings-pane-list connections-pane">
                        <div class="settings-toolbar settings-toolbar-end">
                            <span class="settings-filter">{move || {
                                let nb = connectors.get().map(|v| v.connectors.iter().filter(|c| c.kind == "bundled").count()).unwrap_or(0);
                                let nc = conns_view.get().map(|v| v.connections.len()).unwrap_or(0);
                                format!("{} ({})", t(locale.get(), "settings.nav.connections"), nb + nc)
                            }}</span>
                            <button type="button" class="settings-add-btn" on:click=move |_| {
                                conn_form.set(Some(new_conn_form()));
                                conn_test_msg.set(None);
                            }>{move || t(locale.get(), "conn.add")}</button>
                        </div>
                        <p class="settings-note">{move || t(locale.get(), "settings.applies_new_session")}</p>
                        <div class="conn-group-label">{move || t(locale.get(), "conn.featured")}</div>
                        <div class="settings-list">
                            <For each=move || connectors.get().map(|v| v.connectors.into_iter().filter(|c| c.kind == "bundled").collect::<Vec<_>>()).unwrap_or_default() key=|c| c.key.clone() let:c>
                                {
                                    let key_open = c.key.clone();
                                    let key_toggle = c.key.clone();
                                    let n_tools = c.tools.len();
                                    let enabled = c.enabled;
                                    view! {
                                        <div class="settings-list-row settings-list-row-link"
                                            on:click=move |_| open_conn_key.set(Some(key_open.clone()))>
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">{c.name.clone()}</span>
                                                <span class="settings-list-sub">{move || tf(locale.get(), "conn.tools_count", &[("n", &n_tools.to_string())])}</span>
                                            </div>
                                            <div class="settings-list-actions">
                                                <label class="toggle" on:click=move |ev| ev.stop_propagation()>
                                                    <input type="checkbox" prop:checked=enabled on:change=move |ev| {
                                                        let key = key_toggle.clone();
                                                        let on = event_target_checked(&ev);
                                                        spawn_local(async move {
                                                            let arg = to_value(&serde_json::json!({ "key": key, "enabled": on })).unwrap();
                                                            let _ = invoke_checked("set_connector_enabled", arg).await;
                                                            refresh_conns.call(());
                                                        });
                                                    } />
                                                    <span class="toggle-track" aria-hidden="true"></span>
                                                </label>
                                                <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                            </div>
                                        </div>
                                    }
                                }
                            </For>
                        </div>
                        {move || conns_view.get().map(|v| v.connections.len()).unwrap_or(0).gt(&0).then(|| view! {
                            <div class="conn-group-label">{move || t(locale.get(), "conn.custom")}</div>
                        })}
                        <div class="settings-list">
                            <For each=move || conns_view.get().map(|v| v.connections).unwrap_or_default() key=|c| c.id.clone() let:c>
                                {
                                    let id_del = c.id.clone();
                                    let id_toggle = c.id.clone();
                                    let id_open = c.id.clone();
                                    let row_open = c.clone();
                                    let row_edit = c.clone();
                                    let kind_badge = match &c.transport {
                                        ConnTransport::Stdio { .. } => "stdio",
                                        ConnTransport::Http { .. } => "http",
                                    };
                                    let auth_badge = match &c.transport {
                                        ConnTransport::Http { auth, .. } if auth == "oauth" => Some("OAuth"),
                                        _ => None,
                                    };
                                    let enabled = c.enabled;
                                    view! {
                                        <div class="settings-list-row settings-list-row-link"
                                            on:click=move |_| {
                                                open_conn_key.set(Some(id_open.clone()));
                                                load_custom_conn_tools.call(row_open.clone());
                                            }>
                                            <div class="settings-list-main">
                                                <span class="settings-list-title">
                                                    {c.name.clone()}
                                                    " "
                                                    <span class="badge">{kind_badge}</span>
                                                    {auth_badge.map(|auth| view! { <span class="badge">{auth}</span> })}
                                                </span>
                                                <span class="settings-list-sub">
                                                    {match &c.transport {
                                                        ConnTransport::Stdio { command, .. } => command.clone(),
                                                        ConnTransport::Http { url, .. } => url.clone(),
                                                    }}
                                                </span>
                                                <span class="settings-list-sub">
                                                    {move || t(locale.get(), if enabled {
                                                        "conn.status.enabled"
                                                    } else {
                                                        "conn.status.disabled"
                                                    })}
                                                </span>
                                            </div>
                                            <div class="settings-list-actions">
                                                <button class="settings-list-edit" type="button"
                                                    title=move || t(locale.get(), "conn.edit")
                                                    aria-label=move || t(locale.get(), "conn.edit")
                                                    on:click=move |ev| {
                                                        ev.stop_propagation();
                                                        conn_form.set(Some(conn_form_from_row(&row_edit)));
                                                        conn_test_msg.set(None);
                                                    }>{compose_icon("edit")}</button>
                                                <button class="settings-list-remove" type="button" title=move || crate::i18n::tr(locale.get(), "a11y.remove") on:click=move |ev| {
                                                    ev.stop_propagation();
                                                    let id = id_del.clone();
                                                    spawn_local(async move {
                                                        let arg = to_value(&serde_json::json!({ "id": id })).unwrap();
                                                        let _ = invoke_checked("delete_mcp_connection", arg).await;
                                                        refresh_conns.call(());
                                                    });
                                                }>{compose_icon("close")}</button>
                                                <label class="toggle" on:click=move |ev| ev.stop_propagation()>
                                                    <input type="checkbox" prop:checked=c.enabled on:change=move |ev| {
                                                        let id = id_toggle.clone();
                                                        let on = event_target_checked(&ev);
                                                        spawn_local(async move {
                                                            let arg = to_value(&serde_json::json!({ "id": id, "enabled": on })).unwrap();
                                                            let _ = invoke_checked("set_mcp_connection_enabled", arg).await;
                                                            refresh_conns.call(());
                                                        });
                                                    } />
                                                    <span class="toggle-track" aria-hidden="true"></span>
                                                </label>
                                                <span class="settings-list-chevron" aria-hidden="true">{crate::app_support::compose_icon("chevron-right")}</span>
                                            </div>
                                        </div>
                                    }
                                }
                            </For>
                        </div>
                    </div>
                        }.into_view()
                    }
                })}
            </div>
            {move || delete_confirm.get().map(|target| {
                let label = target.label().to_string();
                let is_plugin = matches!(target, DeleteConfirm::Plugin { .. });
                let is_skill = matches!(target, DeleteConfirm::Skill { .. });
                let is_project_skill_copy = matches!(target, DeleteConfirm::ProjectSkillCopy { .. });
                let is_host = matches!(target, DeleteConfirm::Host { .. });
                let is_codex_account = matches!(target, DeleteConfirm::CodexAccount { .. });
                let host_detail = match &target {
                    DeleteConfirm::Host { detail, .. } => Some(detail.clone()),
                    _ => None,
                };
                let (message_key, placeholder, action_key, test_id) = if is_plugin {
                    ("plugins.remove_confirm", "plugin", "plugins.remove", "plugin-remove-confirm")
                } else if is_skill {
                    ("skills.remove_confirm", "skill", "skills.remove", "skill-remove-confirm")
                } else if is_project_skill_copy {
                    ("skills.remove_project_copy_confirm", "skill", "skills.remove_project_copy", "skill-project-copy-remove-confirm")
                } else if is_host {
                    ("hosts.remove_confirm", "host", "environments.remove", "host-remove-confirm")
                } else if is_codex_account {
                    ("subscriptions.remove_account_confirm", "account", "subscriptions.remove_account", "codex-account-remove-confirm")
                } else {
                    ("models.remove_confirm", "model", "models.remove", "model-delete-confirm")
                };
                view! {
                    <div class="overlay" data-testid=test_id>
                        <div class="modal confirm-modal">
                            <h2>{move || t(locale.get(), "confirm.title")}</h2>
                            <div class="hint">{move || tf(
                                locale.get(),
                                message_key,
                                &[(placeholder, &label)],
                            )}</div>
                            {host_detail.clone().map(|detail| view! {
                                <div class="hint host-disposal-detail" data-testid="host-disposal-detail">{detail}</div>
                            })}
                            <div class="row">
                                <button on:click=move |_| delete_confirm.set(None)>
                                    {move || t(locale.get(), "settings.cancel")}
                                </button>
                                <button class="primary" on:click=move |_| {
                                    let target = target.clone();
                                    delete_confirm.set(None);
                                    spawn_local(async move {
                                        match target {
                                            DeleteConfirm::Model { id, .. } => {
                                                let arg = to_value(&serde_json::json!({ "id": id })).unwrap();
                                                if let Ok(value) = invoke_checked("remove_model", arg).await {
                                                    if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<ModelProfile>>(value) {
                                                        models.set(list);
                                                    }
                                                }
                                            }
                                            DeleteConfirm::Acp { id, .. } => {
                                                settings_busy.set(true);
                                                let args = to_value(&serde_json::json!({ "id": id.clone() })).unwrap();
                                                match invoke_checked("remove_acp_agent", args).await {
                                                    Ok(value) => {
                                                        if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<AcpAgentProfile>>(value) {
                                                            acp_agents.set(list);
                                                            acp_infos.update(|infos| {
                                                                infos.remove(&id);
                                                            });
                                                            if active_acp_agent_id.get().as_deref() == Some(id.as_str()) {
                                                                active_acp_agent_id.set(None);
                                                            }
                                                        }
                                                    }
                                                    Err(error) => acp_form_msg.set(Some((false, js_error_text(error)))),
                                                }
                                                settings_busy.set(false);
                                            }
                                            DeleteConfirm::Plugin { id, version, .. } => {
                                                remove_plugin.call((id, version));
                                            }
                                            DeleteConfirm::Host { alias, .. } => {
                                                remove_ssh_host.call(alias);
                                            }
                                            DeleteConfirm::CodexAccount { id, .. } => {
                                                let arg = to_value(&serde_json::json!({ "accountId": id })).unwrap();
                                                match invoke_checked("remove_codex_account", arg)
                                                    .await
                                                    .map_err(js_error_text)
                                                    .and_then(|value| serde_wasm_bindgen::from_value::<Vec<codex_login::CodexAccount>>(value).map_err(|error| error.to_string()))
                                                {
                                                    Ok(list) => {
                                                        codex_usage.update(|usage| { usage.remove(&id); });
                                                        subscription_status.update(|statuses| {
                                                            statuses.insert("codex".into(), Ok(list.iter().any(|account| account.active)));
                                                        });
                                                        codex_accounts.set(list);
                                                        if let Ok(value) = invoke_checked("list_models", JsValue::UNDEFINED).await {
                                                            if let Ok(list) = serde_wasm_bindgen::from_value::<Vec<ModelProfile>>(value) {
                                                                models.set(list);
                                                            }
                                                        }
                                                    }
                                                    Err(error) => codex_account_msg.set(Some((false, error))),
                                                }
                                            }
                                            DeleteConfirm::Skill { name, .. } => {
                                                let arg = to_value(&serde_json::json!({ "name": name })).unwrap();
                                                match invoke_checked("remove_skill", arg).await {
                                                    Ok(_) => {
                                                        skills_msg.set(Some((true, t(locale.get(), "skills.removed").into())));
                                                        refresh_skills.call(());
                                                    }
                                                    Err(error) => {
                                                        skills_msg.set(Some((
                                                            false,
                                                            localize_backend(locale.get(), &js_error_text(error)),
                                                        )));
                                                    }
                                                }
                                            }
                                            DeleteConfirm::ProjectSkillCopy { name, .. } => {
                                                let arg = to_value(&serde_json::json!({ "name": name })).unwrap();
                                                match invoke_checked("remove_project_skill_copy", arg).await {
                                                    Ok(_) => {
                                                        skills_msg.set(Some((true, t(locale.get(), "skills.project_copy_removed"))));
                                                        refresh_skills.call(());
                                                    }
                                                    Err(error) => {
                                                        skills_msg.set(Some((
                                                            false,
                                                            localize_backend(locale.get(), &js_error_text(error)),
                                                        )));
                                                    }
                                                }
                                            }
                                        }
                                    });
                                }>{move || t(locale.get(), action_key)}</button>
                            </div>
                        </div>
                    </div>
                }
            })}
        </div>
}.into_view())
    }
}
