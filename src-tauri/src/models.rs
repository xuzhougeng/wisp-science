//! Model profiles: several named LLM configs (provider + API URL + model +
//! its own key), one of them active. The active profile drives every turn —
//! `load_settings` resolves through here — and the composer switches it.
//!
//! Legacy single-model installs are migrated into one "default" profile the
//! first time this is read, so nothing breaks and no key is lost.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tauri::State;

pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

fn default_context_window() -> u64 {
    DEFAULT_CONTEXT_WINDOW
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub provider: String,
    /// Shared credential root for one API access. Protocol-specific paths
    /// live in `endpoint_suffix`. Profiles on the same root share a key only
    /// when they currently hold the same stored secret; a second access on
    /// this URL can keep a different key.
    pub api_url: String,
    #[serde(default)]
    pub endpoint_suffix: String,
    pub model: String,
    /// Computed on read from the keyring; never part of the persisted JSON.
    #[serde(default)]
    pub has_api_key: bool,
    /// Computed on read; true for the active profile.
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub max_tokens: u64,
    /// Total input + output context capacity advertised for this model. Reader
    /// session splitting uses this value; it is not sent to the provider.
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    #[serde(default)]
    pub reasoning_effort: String,
    /// Reasoning levels the API endpoint's own model list reported for this
    /// exact model id (for example a local gateway's `reasoning_levels`). Used
    /// only when the baked catalog has no exact entry for the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoint_efforts: Vec<String>,
    /// OpenAI-compatible HTTP `service_tier`. Empty = omit (provider default);
    /// `priority` = Fast. Ignored for unsupported providers.
    #[serde(default)]
    pub service_tier: String,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default = "default_send_user_agent")]
    pub send_user_agent: bool,
    #[serde(default)]
    pub send_session_id: Option<bool>,
    #[serde(default)]
    pub session_header_name: String,
    /// Capability marker: this API model can accept image input.
    #[serde(default)]
    pub supports_vision: bool,
    /// Computed on read / accepted on save; true when this profile is assigned
    /// to image analysis. Serialized so the UI can restore the checkbox.
    #[serde(default)]
    pub use_for_vision: bool,
    /// Opt-in pool for on-demand expert consultations. Never auto-selected
    /// as the everyday model when added or used as a fallback.
    #[serde(default)]
    pub use_for_expert: bool,
    /// Computed on read / accepted on save; true when this profile is assigned
    /// to the Scientific Illustrator's raster image-generation tool.
    #[serde(default)]
    pub use_for_image_generation: bool,
    /// Persistent image role, separate from the one currently assigned image
    /// profile. Custom IDs must not turn into chat models when deselected.
    #[serde(default)]
    pub image_generation_capable: bool,
    /// OpenAI image size (`auto`, `1024x1024`, …). Empty means the tool default.
    #[serde(default)]
    pub image_size: String,
    /// Image quality (`auto`/`low`/`medium`/`high`, or Grok `low`/`medium`).
    #[serde(default)]
    pub image_quality: String,
    /// Grok Imagine aspect ratio (`auto`, `1:1`, `16:9`, …).
    #[serde(default)]
    pub image_aspect_ratio: String,
    /// Grok Imagine resolution (`1k` or `2k`).
    #[serde(default)]
    pub image_resolution: String,
    /// Computed on read / accepted on save; true when this profile is assigned
    /// to the video-generation tool.
    #[serde(default)]
    pub use_for_video_generation: bool,
    /// Video length in seconds (1–15). None means the tool default.
    #[serde(default)]
    pub video_duration_secs: Option<u32>,
    /// Video aspect ratio (`16:9`, `9:16`, `1:1`, `4:3`, `3:4`).
    #[serde(default)]
    pub video_aspect_ratio: Option<String>,
    /// Video resolution (`480p`, `720p`, `1080p`).
    #[serde(default)]
    pub video_resolution: Option<String>,
    /// Route for this API endpoint, shared by every profile on it: `None` or
    /// empty inherits Settings → Network, `none` is direct, else a proxy URL.
    /// Omitted on save, it keeps the endpoint's current route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImageGenerationOptions {
    pub provider: String,
    pub user_agent: String,
    pub send_user_agent: bool,
    pub send_session_id: Option<bool>,
    pub session_header_name: String,
    pub size: String,
    pub quality: String,
    pub aspect_ratio: String,
    pub resolution: String,
}

impl Default for ImageGenerationOptions {
    fn default() -> Self {
        Self {
            provider: String::new(),
            user_agent: String::new(),
            send_user_agent: true,
            send_session_id: None,
            session_header_name: String::new(),
            size: String::new(),
            quality: String::new(),
            aspect_ratio: String::new(),
            resolution: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VideoGenerationOptions {
    pub user_agent: String,
    pub send_user_agent: bool,
    pub send_session_id: Option<bool>,
    pub session_header_name: String,
    pub duration_secs: u32,
    pub aspect_ratio: String,
    pub resolution: String,
}

impl Default for VideoGenerationOptions {
    fn default() -> Self {
        Self {
            user_agent: String::new(),
            send_user_agent: true,
            send_session_id: None,
            session_header_name: String::new(),
            duration_secs: 5,
            aspect_ratio: "16:9".into(),
            resolution: "720p".into(),
        }
    }
}

const PROFILES_KEY: &str = "model_profiles";
/// Holds the last `model_profiles` value that failed to parse, verbatim.
const PROFILES_BACKUP_KEY: &str = "model_profiles_unreadable_backup";
pub(crate) const ACTIVE_KEY: &str = "active_model_id";
/// Global default model for subagents (`delegate_tasks` children and
/// `dispatch_subagent` conversations). Missing or empty follows the
/// delegating conversation's model (#1638).
pub(crate) const SUBAGENT_MODEL_KEY: &str = "subagent_model_id";
const VISION_KEY: &str = "vision_model_id";
const IMAGE_GENERATION_KEY: &str = "image_generation_model_id";
const VIDEO_GENERATION_KEY: &str = "video_generation_model_id";
const LEGACY_KEY_SECRET: &str = "api_key";
const CUSTOM_CREDENTIALS_KEY: &str = "custom_credentials";
const CUSTOM_CREDENTIAL_SECRET_PREFIX: &str = "custom_credential:";

fn secret_name(id: &str) -> String {
    format!("model_key:{id}")
}

fn normalize_endpoint_suffix(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    if value.contains("://")
        || value.starts_with("//")
        || value.contains('?')
        || value.contains('#')
    {
        return Err(
            "Endpoint suffix must be a URL path without a host, query, or fragment.".into(),
        );
    }
    let value = value.trim_matches('/');
    if value.is_empty() {
        return Ok(String::new());
    }
    if value.split('/').any(|segment| segment == "..") {
        return Err("Endpoint suffix cannot contain '..' path segments.".into());
    }
    // A protocol path such as `/anthropic` or `/v1/images/generations`. Any
    // other text (spaces, non-ASCII words) would only be percent-encoded into
    // a request URL that no gateway serves.
    if !value.bytes().all(endpoint_suffix_byte) || value.contains("//") {
        return Err(
            "Endpoint suffix must be a URL path such as /anthropic (letters, digits, - . _ ~ and /)."
                .into(),
        );
    }
    Ok(format!("/{value}"))
}

fn endpoint_suffix_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~' | b':' | b'@')
}

/// A model API on this machine: localhost, 127.0.0.0/8 or [::1]. Local
/// gateways usually take any key or none, so an empty key is allowed there.
pub(crate) fn is_loopback_api_url(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(host)) => {
            host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Providers whose requests can go out without a key to a local gateway.
pub(crate) fn keyless_local_gateway(provider: &str, api_url: &str) -> bool {
    matches!(provider, "openai" | "openai_responses" | "anthropic") && is_loopback_api_url(api_url)
}

/// Whether the active model can authenticate: a stored key or token, or a
/// local gateway that needs none. The UI's "model not set up" notice and the
/// run-time check must agree, so both ask here.
pub(crate) fn model_access_ready(
    provider: &str,
    api_url: &str,
    model: &str,
    api_key: &str,
) -> bool {
    !api_key.is_empty() || (!model.trim().is_empty() && keyless_local_gateway(provider, api_url))
}

/// A profile that can run a turn: a model id and, for API-key providers, a
/// base URL. The fresh-install placeholder has neither.
fn profile_is_configured(profile: &ModelProfile) -> bool {
    !profile.model.trim().is_empty()
        && (is_subscription_provider(&profile.provider) || !profile.api_url.trim().is_empty())
}

/// The fresh-install placeholder used to be named "Default", which then read
/// like a model name in the composer and on replies. Its display name falls
/// back to the model id (empty until configured).
fn without_placeholder_label(mut profile: ModelProfile) -> ModelProfile {
    if profile.label.trim().is_empty()
        || (profile.id == "default" && profile.label == PLACEHOLDER_LABEL)
    {
        profile.label = profile.model.trim().to_string();
    }
    profile
}

const PLACEHOLDER_LABEL: &str = "Default";

pub(crate) fn join_api_url(base_url: &str, endpoint_suffix: &str) -> String {
    let base_url = base_url.trim().trim_end_matches('/');
    let endpoint_suffix = endpoint_suffix.trim().trim_matches('/');
    if endpoint_suffix.is_empty() {
        base_url.to_string()
    } else {
        format!("{base_url}/{endpoint_suffix}")
    }
}

fn effective_api_url(profile: &ModelProfile) -> String {
    join_api_url(&profile.api_url, &profile.endpoint_suffix)
}

/// Identity of an LLM host: the API origin, not the provider enum and not the
/// model id. `openai` covers DeepSeek, official OpenAI, and local gateways;
/// those must not inherit a key from each other. OpenAI Chat and Responses on
/// the same host may share a key, but a second pasted key on that host stays
/// on its own batch.
pub(crate) fn normalize_endpoint(url: &str) -> String {
    let url = url.trim();
    if url.is_empty() {
        return String::new();
    }
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https://", rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        ("http://", rest)
    } else {
        ("", url)
    };
    let rest = if scheme.is_empty() {
        rest.to_string()
    } else {
        match rest.split_once('/') {
            Some((host, path)) => format!("{}/{}", host.to_ascii_lowercase(), path),
            None => rest.to_ascii_lowercase(),
        }
    };
    let mut endpoint = format!("{scheme}{rest}");
    loop {
        while endpoint.ends_with('/') {
            endpoint.pop();
        }
        let Some(stripped) = [
            "/v1/messages",
            "/v1/chat/completions",
            "/chat/completions",
            "/responses",
            "/v1beta/openai",
            "/v1beta",
            "/v1",
        ]
        .into_iter()
        .find_map(|suffix| endpoint.strip_suffix(suffix).map(str::to_string)) else {
            break;
        };
        endpoint = stripped;
    }
    endpoint
}

fn same_endpoint(left: &str, right: &str) -> bool {
    let left = normalize_endpoint(left);
    !left.is_empty() && left == normalize_endpoint(right)
}

/// Subscription profiles hold an OAuth access token that rotates with its
/// refresh token. It is not an API key and must not be shared with siblings.
pub(crate) fn is_subscription_provider(provider: &str) -> bool {
    matches!(provider, "openai_codex" | "openai_chatgpt" | "xai_oauth")
}

fn sibling_key(profiles: &[ModelProfile], api_url: &str, exclude_id: &str) -> String {
    profiles
        .iter()
        .filter(|profile| {
            profile.id != exclude_id
                && !is_subscription_provider(&profile.provider)
                && same_endpoint(&profile.api_url, api_url)
        })
        .map(|profile| key_for(&profile.id))
        .find(|key| !key.is_empty())
        .unwrap_or_default()
}

/// Write a pasted key to this profile.
///
/// If this profile already had a key, also rotate every same-endpoint sibling
/// that currently shares that previous key. A pasted key on a new profile
/// (no previous key) stays on this profile, so a second credential can live
/// on the same Base URL without overwriting an existing batch.
///
/// If no key is pasted and this profile has none, copy a sibling's key so
/// adding another model on the same URL does not require pasting again.
fn store_profile_key(
    id: &str,
    key: Option<&str>,
    api_url: &str,
    profiles: &[ModelProfile],
) -> Result<(), String> {
    // A subscription is an OAuth token pair, not a shared API key.
    // Inheriting or rotating it would detach the refresh token from the access token.
    if profiles
        .iter()
        .any(|profile| profile.id == id && is_subscription_provider(&profile.provider))
    {
        return Ok(());
    }
    if let Some(key) = key.map(str::trim).filter(|key| !key.is_empty()) {
        let previous = key_for(id);
        secret_set(&secret_name(id), key)?;
        if !previous.is_empty() && previous != key {
            for profile in profiles {
                if profile.id != id
                    && !is_subscription_provider(&profile.provider)
                    && same_endpoint(&profile.api_url, api_url)
                    && key_for(&profile.id) == previous
                {
                    secret_set(&secret_name(&profile.id), key)?;
                }
            }
        }
        return Ok(());
    }
    if key_for(id).is_empty() {
        let inherited = sibling_key(profiles, api_url, id);
        if !inherited.is_empty() {
            secret_set(&secret_name(id), &inherited)?;
        }
    }
    Ok(())
}

/// Process-lifetime cache of resolved secrets, keyed by keyring name.
///
/// On macOS the OS keyring pops a login-password prompt whenever the calling
/// app's code signature doesn't match the stored item's ACL (e.g. after the
/// unsigned→signed jump in v0.4.2). `decorated()` read the keyring once *per
/// profile on every UI refresh*, turning that into an endless prompt storm
/// (issue #85). Caching means the keyring is touched at most once per key per
/// launch; a denied prompt is remembered as empty so it stops nagging too.
/// Writes go through `secret_set`/`secret_del` so the cache never goes stale.
/// ponytail: holds keys in memory for the session (the process already does
/// while running a turn); values are dropped on process exit.
fn secret_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn secret_get(name: &str) -> String {
    if let Some(v) = secret_cache().lock().unwrap().get(name) {
        return v.clone();
    }
    let v = wisp_store::secrets::Secret::get(name)
        .ok()
        .unwrap_or_default();
    secret_cache()
        .lock()
        .unwrap()
        .insert(name.to_string(), v.clone());
    v
}

pub(crate) fn secret_set(name: &str, value: &str) -> Result<(), String> {
    wisp_store::secrets::Secret::set(name, value).map_err(|e| e.to_string())?;
    secret_cache()
        .lock()
        .unwrap()
        .insert(name.to_string(), value.to_string());
    Ok(())
}

pub(crate) fn secret_del(name: &str) -> Result<(), String> {
    let r = wisp_store::secrets::Secret::delete(name).map_err(|e| e.to_string());
    // Remember "absent" so existence checks don't re-hit (and re-prompt) the keyring.
    secret_cache()
        .lock()
        .unwrap()
        .insert(name.to_string(), String::new());
    r
}

/// Service credentials (#115): API keys/emails for external services that
/// skills and bundled MCP tools authenticate to. Each is stored in the OS
/// keyring (same cache as model keys, read at most once per launch) and
/// injected as an env var into spawned Python/MCP processes. `id` is the
/// stable UI/command identifier; `secret` is the keyring name; `env` is the
/// variable the consuming Python reads.
struct Credential {
    id: &'static str,
    secret: &'static str,
    env: &'static str,
}

/// User-defined credential metadata. The value is deliberately absent: only
/// this non-secret name/environment mapping is persisted in SQLite, while the
/// value stays in the OS keyring under an id-derived entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomCredential {
    pub id: String,
    pub name: String,
    pub env_var: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomCredentialStatus {
    pub id: String,
    pub name: String,
    pub env_var: String,
    pub present: bool,
}

const CREDENTIALS: &[Credential] = &[
    Credential {
        id: "openalex_api_key",
        secret: "openalex_api_key",
        env: "OPENALEX_API_KEY",
    },
    Credential {
        id: "ncbi_api_key",
        secret: "ncbi_api_key",
        env: "NCBI_API_KEY",
    },
    Credential {
        id: "ncbi_email",
        secret: "ncbi_email",
        env: "NCBI_EMAIL",
    },
    Credential {
        id: "openfda_api_key",
        secret: "openfda_api_key",
        env: "OPENFDA_API_KEY",
    },
    // The TypeSafe preset's key for the decision model (`decision_model.rs`),
    // still exported to local tool processes.
    Credential {
        id: "typesafe_api_key",
        secret: "typesafe_api_key",
        env: "TYPESAFE_API_KEY",
    },
];

fn credential(id: &str) -> Option<&'static Credential> {
    CREDENTIALS.iter().find(|c| c.id == id)
}

fn custom_credentials_cache() -> &'static Mutex<Vec<CustomCredential>> {
    static CACHE: OnceLock<Mutex<Vec<CustomCredential>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn custom_secret_name(id: &str) -> String {
    format!("{CUSTOM_CREDENTIAL_SECRET_PREFIX}{id}")
}

fn valid_env_var(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some('_' | 'A'..='Z' | 'a'..='z'))
        && chars.all(|ch| matches!(ch, '_' | 'A'..='Z' | 'a'..='z' | '0'..='9'))
}

fn validate_custom_credential(name: &str, env_var: &str, value: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Credential name is required.".into());
    }
    if name.len() > 80 {
        return Err("Credential name must be 80 characters or fewer.".into());
    }
    if env_var.is_empty() {
        return Err("Environment variable is required.".into());
    }
    if env_var.len() > 128 || !valid_env_var(env_var) {
        return Err(
            "Environment variable must start with a letter or underscore and contain only letters, numbers, and underscores."
                .into(),
        );
    }
    if value.is_empty() {
        return Err("Credential value is required.".into());
    }
    Ok(())
}

fn sanitized_custom_credentials(raw: &str) -> Vec<CustomCredential> {
    let mut ids = std::collections::HashSet::new();
    let mut env_vars = std::collections::HashSet::new();
    serde_json::from_str::<Vec<CustomCredential>>(raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|credential| {
            let env_key = credential.env_var.to_ascii_uppercase();
            uuid::Uuid::parse_str(&credential.id).is_ok()
                && !credential.name.trim().is_empty()
                && valid_env_var(&credential.env_var)
                && ids.insert(credential.id.clone())
                && env_vars.insert(env_key)
        })
        .collect()
}

/// Load user-defined credential metadata from SQLite into the synchronous
/// process cache used by runtime/MCP launch paths.
pub async fn load_custom_credentials(
    store: &wisp_store::Store,
) -> Result<Vec<CustomCredential>, String> {
    let raw = store
        .get_setting(CUSTOM_CREDENTIALS_KEY)
        .await
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let credentials = sanitized_custom_credentials(&raw);
    *custom_credentials_cache().lock().unwrap() = credentials.clone();
    Ok(credentials)
}

async fn save_custom_credentials(
    store: &wisp_store::Store,
    credentials: &[CustomCredential],
) -> Result<(), String> {
    let raw = serde_json::to_string(credentials).map_err(|error| error.to_string())?;
    store
        .set_setting(CUSTOM_CREDENTIALS_KEY, &raw)
        .await
        .map_err(|error| error.to_string())?;
    *custom_credentials_cache().lock().unwrap() = credentials.to_vec();
    Ok(())
}

pub async fn custom_credential_status(
    store: &wisp_store::Store,
) -> Result<Vec<CustomCredentialStatus>, String> {
    Ok(load_custom_credentials(store)
        .await?
        .into_iter()
        .map(|credential| CustomCredentialStatus {
            present: !secret_get(&custom_secret_name(&credential.id)).is_empty(),
            id: credential.id,
            name: credential.name,
            env_var: credential.env_var,
        })
        .collect())
}

pub async fn add_custom_credential(
    store: &wisp_store::Store,
    name: &str,
    env_var: &str,
    value: &str,
) -> Result<CustomCredentialStatus, String> {
    let name = name.trim();
    let env_var = env_var.trim();
    let value = value.trim();
    validate_custom_credential(name, env_var, value)?;

    let mut credentials = load_custom_credentials(store).await?;
    if CREDENTIALS
        .iter()
        .any(|credential| credential.env.eq_ignore_ascii_case(env_var))
    {
        return Err(format!(
            "A credential already uses environment variable {env_var}."
        ));
    }

    // Re-adding an env var that already has a row overwrites it in place, so a
    // cleared or lost value never blocks reconfiguration (#335).
    if let Some(existing) = credentials
        .iter_mut()
        .find(|credential| credential.env_var.eq_ignore_ascii_case(env_var))
    {
        existing.name = name.to_string();
        let credential = existing.clone();
        secret_set(&custom_secret_name(&credential.id), value)?;
        save_custom_credentials(store, &credentials).await?;
        return Ok(CustomCredentialStatus {
            id: credential.id,
            name: credential.name,
            env_var: credential.env_var,
            present: true,
        });
    }

    let credential = CustomCredential {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_string(),
        env_var: env_var.to_string(),
    };
    let secret_name = custom_secret_name(&credential.id);
    secret_set(&secret_name, value)?;
    credentials.push(credential.clone());
    if let Err(error) = save_custom_credentials(store, &credentials).await {
        let _ = secret_del(&secret_name);
        return Err(error);
    }
    Ok(CustomCredentialStatus {
        id: credential.id,
        name: credential.name,
        env_var: credential.env_var,
        present: true,
    })
}

pub async fn remove_custom_credential(store: &wisp_store::Store, id: &str) -> Result<(), String> {
    let mut credentials = load_custom_credentials(store).await?;
    let index = credentials
        .iter()
        .position(|credential| credential.id == id)
        .ok_or_else(|| format!("unknown custom credential: {id}"))?;
    let secret_name = custom_secret_name(id);
    if !secret_get(&secret_name).is_empty() {
        secret_del(&secret_name)?;
    }
    credentials.remove(index);
    save_custom_credentials(store, &credentials).await
}

/// `(id, present)` for every known credential, for the Settings UI.
pub fn credential_status() -> Vec<(String, bool)> {
    let mut status = CREDENTIALS
        .iter()
        .map(|c| (c.id.to_string(), !secret_get(c.secret).is_empty()))
        .collect::<Vec<_>>();
    status.extend(custom_credentials_cache().lock().unwrap().iter().map(|c| {
        (
            c.id.clone(),
            !secret_get(&custom_secret_name(&c.id)).is_empty(),
        )
    }));
    status
}

/// Store (or clear, when `value` is blank) a credential by id. Returns an
/// error for an unknown id.
pub fn store_credential(id: &str, value: &str) -> Result<(), String> {
    let secret = credential(id)
        .map(|credential| credential.secret.to_string())
        .or_else(|| {
            custom_credentials_cache()
                .lock()
                .unwrap()
                .iter()
                .find(|credential| credential.id == id)
                .map(|credential| custom_secret_name(&credential.id))
        })
        .ok_or_else(|| format!("unknown credential: {id}"))?;
    let value = value.trim();
    if value.is_empty() {
        // Clearing a never-stored key is fine — cache records "absent".
        let _ = secret_del(&secret);
        Ok(())
    } else {
        secret_set(&secret, value)
    }
}

/// Extra env vars for spawned service processes (Python REPL kernel and the
/// bundled bio-tools MCP server), so skills and literature tools can
/// authenticate to external APIs. Only set credentials are included.
pub fn service_env() -> Vec<(String, String)> {
    let mut env = CREDENTIALS
        .iter()
        .filter_map(|c| {
            let v = secret_get(c.secret);
            (!v.is_empty()).then(|| (c.env.to_string(), v))
        })
        .collect::<Vec<_>>();
    env.extend(
        custom_credentials_cache()
            .lock()
            .unwrap()
            .iter()
            .filter_map(|credential| {
                let value = secret_get(&custom_secret_name(&credential.id));
                (!value.is_empty()).then(|| (credential.env_var.clone(), value))
            }),
    );
    env
}

async fn load_raw(store: &wisp_store::Store) -> Vec<ModelProfile> {
    let Some(raw) = store.get_setting(PROFILES_KEY).await.ok().flatten() else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<ModelProfile>>(&raw) {
        Ok(profiles) => profiles,
        Err(error) => {
            // An unreadable list must not look like a fresh install: callers
            // save over this setting, which would erase every saved profile.
            // Keep the original value and whatever entries still parse.
            let salvaged = salvage_profiles(&raw);
            tracing::warn!(
                %error,
                salvaged = salvaged.len(),
                "saved model profiles could not be read; the original value is kept in {PROFILES_BACKUP_KEY}"
            );
            let backed_up = store.get_setting(PROFILES_BACKUP_KEY).await.ok().flatten();
            if backed_up.as_deref() != Some(raw.as_str()) {
                let _ = store.set_setting(PROFILES_BACKUP_KEY, &raw).await;
            }
            salvaged
        }
    }
}

/// The entries of an unreadable profile list that are still valid on their own.
fn salvage_profiles(raw: &str) -> Vec<ModelProfile> {
    serde_json::from_str::<Vec<serde_json::Value>>(raw)
        .map(|items| {
            items
                .into_iter()
                .filter_map(|item| serde_json::from_value(item).ok())
                .collect()
        })
        .unwrap_or_default()
}

async fn save_raw(store: &wisp_store::Store, profiles: &[ModelProfile]) -> Result<(), String> {
    let json = serde_json::to_string(profiles).map_err(|e| e.to_string())?;
    store
        .set_setting(PROFILES_KEY, &json)
        .await
        .map_err(|e| e.to_string())?;
    remember_routes(profiles);
    Ok(())
}

fn remember_routes(profiles: &[ModelProfile]) {
    crate::network::remember_model_routes(
        profiles
            .iter()
            .map(|profile| crate::network::ModelRoute {
                provider: profile.provider.clone(),
                endpoint: normalize_endpoint(&profile.api_url),
                url: effective_api_url(profile),
                proxy: profile.proxy_url.clone().unwrap_or_default(),
            })
            .collect(),
    );
}

/// Publish saved profiles' routes for `network::model_proxy`.
pub(crate) async fn refresh_routes(store: &wisp_store::Store) {
    remember_routes(&load_raw(store).await);
}

/// The saved route of `profile`'s API endpoint: its own when it stays on the
/// same endpoint, else that of another model already on the endpoint.
fn endpoint_proxy(profiles: &[ModelProfile], profile: &ModelProfile) -> Option<String> {
    profiles
        .iter()
        .find(|old| old.id == profile.id && same_endpoint(&old.api_url, &profile.api_url))
        .or_else(|| {
            profiles.iter().find(|other| {
                !is_subscription_provider(&other.provider)
                    && same_endpoint(&other.api_url, &profile.api_url)
            })
        })
        .and_then(|other| other.proxy_url.clone())
}

/// Ensure at least one profile exists. On the first read of a legacy install,
/// migrate the single `provider`/`api_url`/`model` settings + `api_key` secret
/// into a "default" profile so existing users keep working unchanged.
pub(crate) async fn ensure(store: &wisp_store::Store) -> Vec<ModelProfile> {
    let profiles = load_raw(store).await;
    if !profiles.is_empty() {
        remember_routes(&profiles);
        return profiles
            .into_iter()
            .map(without_placeholder_label)
            .map(with_subscription_window)
            .collect();
    }
    let provider = store
        .get_setting("provider")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let api_url = store
        .get_setting("api_url")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let model = store
        .get_setting("model")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let max_tokens = store
        .get_setting("max_tokens")
        .await
        .ok()
        .flatten()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let reasoning_effort = store
        .get_setting("reasoning_effort")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let default = ModelProfile {
        id: "default".into(),
        // Empty until configured: the list shows "Not configured" and every
        // picker falls back to the model id.
        label: model.trim().to_string(),
        provider,
        api_url,
        endpoint_suffix: String::new(),
        model,
        has_api_key: false,
        active: false,
        max_tokens,
        context_window: DEFAULT_CONTEXT_WINDOW,
        reasoning_effort,
        endpoint_efforts: Vec::new(),
        service_tier: String::new(),
        user_agent: String::new(),
        send_user_agent: true,
        send_session_id: None,
        session_header_name: String::new(),
        supports_vision: false,
        use_for_vision: false,
        use_for_expert: false,
        use_for_image_generation: false,
        image_generation_capable: false,
        image_size: String::new(),
        image_quality: String::new(),
        image_aspect_ratio: String::new(),
        image_resolution: String::new(),
        use_for_video_generation: false,
        video_duration_secs: None,
        video_aspect_ratio: None,
        video_resolution: None,
        proxy_url: None,
    };
    let profiles = vec![default];
    let _ = save_raw(store, &profiles).await;
    let _ = store.set_setting(ACTIVE_KEY, "default").await;
    // Carry the legacy key into the default profile's slot so it isn't lost.
    let legacy = secret_get(LEGACY_KEY_SECRET);
    if !legacy.is_empty() {
        let _ = secret_set(&secret_name("default"), &legacy);
    }
    profiles
}

async fn active_id(store: &wisp_store::Store, profiles: &[ModelProfile]) -> String {
    let want = store
        .get_setting(ACTIVE_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if profiles.iter().any(|p| p.id == want && is_chat_model(p)) {
        want
    } else {
        profiles
            .iter()
            .find(|p| is_default_chat_model(p))
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }
}

pub async fn active_profile_id(store: &wisp_store::Store) -> String {
    let profiles = ensure(store).await;
    active_id(store, &profiles).await
}

pub async fn session_profile_id(store: &wisp_store::Store, frame_id: &str) -> String {
    resolve_session_profile(store, frame_id).await.0
}

/// Bind `target` to the chat model, reasoning effort, service tier and
/// subagent-model override that `source` runs on, so a branch keeps its
/// origin's model instead of falling back to the global default.
pub(crate) async fn copy_session_model_settings(
    store: &wisp_store::Store,
    source: &str,
    target: &str,
    project_id: &str,
) -> Result<(), String> {
    let model_id = session_profile_id(store, source).await;
    store
        .set_frame_model(target, project_id, &model_id)
        .await
        .map_err(|error| error.to_string())?;
    let reasoning_effort = store
        .frame_reasoning_effort(source)
        .await
        .map_err(|error| error.to_string())?;
    store
        .set_frame_reasoning_effort(target, project_id, reasoning_effort.as_deref())
        .await
        .map_err(|error| error.to_string())?;
    let service_tier = store
        .frame_service_tier(source)
        .await
        .map_err(|error| error.to_string())?;
    store
        .set_frame_service_tier(target, project_id, service_tier.as_deref())
        .await
        .map_err(|error| error.to_string())?;
    copy_session_subagent_override(store, source, target, project_id).await
}

async fn copy_session_subagent_override(
    store: &wisp_store::Store,
    source: &str,
    target: &str,
    project_id: &str,
) -> Result<(), String> {
    let subagent_model = store
        .frame_subagent_model(source)
        .await
        .map_err(|error| error.to_string())?;
    store
        .set_frame_subagent_model(target, project_id, subagent_model.as_deref())
        .await
        .map_err(|error| error.to_string())
}

/// The global default subagent model: a chat profile id, or empty when
/// subagents follow the delegating conversation's model. A deleted profile
/// reads as empty, so nothing keeps resolving a dead binding.
pub(crate) async fn global_subagent_model_id(store: &wisp_store::Store) -> String {
    let want = store
        .get_setting(SUBAGENT_MODEL_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if want.is_empty() {
        return want;
    }
    let profiles = ensure(store).await;
    if profiles
        .iter()
        .any(|profile| profile.id == want && is_chat_model(profile))
    {
        want
    } else {
        String::new()
    }
}

/// The model a subagent started from `frame_id` runs on. Precedence: the
/// conversation's own override (a profile id, or "" for "follow this
/// conversation"), then the global subagent default, then the conversation's
/// model. The global default outranks the conversation model on purpose:
/// setting it is how the researcher keeps an expensive chat model from being
/// inherited by every worker (#1638).
pub(crate) async fn subagent_profile_id(store: &wisp_store::Store, frame_id: &str) -> String {
    let override_value = store.frame_subagent_model(frame_id).await.ok().flatten();
    match override_value.as_deref() {
        Some("") => return session_profile_id(store, frame_id).await,
        Some(id) => {
            let profiles = ensure(store).await;
            if profiles
                .iter()
                .any(|profile| profile.id == id && is_chat_model(profile))
            {
                return id.to_string();
            }
        }
        None => {}
    }
    let global = global_subagent_model_id(store).await;
    if !global.is_empty() {
        return global;
    }
    session_profile_id(store, frame_id).await
}

/// Bind a dispatched subagent conversation to the model it should run on:
/// `inherit` takes the parent's model (with its effort and tier), otherwise
/// the resolved subagent model. When the worker differs from the parent's
/// model, the parent's effort and tier overrides do not carry over: they were
/// chosen for a different profile, so the worker runs on its own defaults.
pub(crate) async fn bind_subagent_model_settings(
    store: &wisp_store::Store,
    parent: &str,
    child: &str,
    project_id: &str,
    tier: Option<wisp_core::ModelTier>,
) -> Result<String, String> {
    let parent_model = session_profile_id(store, parent).await;
    let model_id = match tier {
        Some(wisp_core::ModelTier::Inherit) => parent_model.clone(),
        Some(wisp_core::ModelTier::Fast) | None => subagent_profile_id(store, parent).await,
    };
    if model_id == parent_model {
        copy_session_model_settings(store, parent, child, project_id).await?;
        return Ok(model_id);
    }
    store
        .set_frame_model(child, project_id, &model_id)
        .await
        .map_err(|error| error.to_string())?;
    store
        .set_frame_reasoning_effort(child, project_id, None)
        .await
        .map_err(|error| error.to_string())?;
    store
        .set_frame_service_tier(child, project_id, None)
        .await
        .map_err(|error| error.to_string())?;
    copy_session_subagent_override(store, parent, child, project_id).await?;
    Ok(model_id)
}

/// Chat profile for `frame_id`. A leftover id (deleted LM Studio profile, etc.)
/// falls back to the active chat model and is rewritten on the frame so later
/// turns do not keep resolving a dead binding (#1070).
pub async fn resolve_session_profile(store: &wisp_store::Store, frame_id: &str) -> (String, bool) {
    let profiles = ensure(store).await;
    let bound = store
        .frame_model(frame_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if profiles
        .iter()
        .any(|profile| profile.id == bound && is_chat_model(profile))
    {
        return (bound, false);
    }
    let fallback = active_id(store, &profiles).await;
    let rebound = !bound.is_empty() && !fallback.is_empty() && bound != fallback;
    if rebound {
        if let Ok(Some(project_id)) = store.frame_project_id(frame_id).await {
            if let Err(error) = store
                .set_frame_model(frame_id, &project_id, &fallback)
                .await
            {
                tracing::warn!(
                    frame_id,
                    bound,
                    fallback,
                    "session model {bound} is gone; could not persist fallback {fallback}: {error}"
                );
            } else {
                tracing::warn!(
                    frame_id,
                    bound,
                    fallback,
                    "session model {bound} is gone; rebound to {fallback}"
                );
            }
        }
    }
    (fallback, rebound)
}

pub async fn session_label(store: &wisp_store::Store, frame_id: &str) -> String {
    if let Some(cfg) = crate::magpie::config(None) {
        return format!("Magpie · {}", cfg.model);
    }
    let profiles = ensure(store).await;
    let id = session_profile_id(store, frame_id).await;
    profiles
        .iter()
        .find(|profile| profile.id == id)
        .map(|profile| profile.label.clone())
        .unwrap_or_default()
}

/// Effective reasoning effort for a conversation: an explicit frame override
/// wins, otherwise the bound model profile supplies its configured default.
/// An empty stored override (written by older builds for "provider default")
/// counts as no override, so the profile default applies again.
pub async fn session_reasoning_effort(
    store: &wisp_store::Store,
    frame_id: &str,
    profile_default: &str,
) -> String {
    if let Ok(Some(effort)) = store.frame_reasoning_effort(frame_id).await {
        if !effort.is_empty() {
            return effort;
        }
    }
    profile_default.to_string()
}

fn normalize_service_tier(raw: &str) -> String {
    match raw.trim() {
        "priority" | "fast" => "priority".into(),
        _ => String::new(),
    }
}

/// Effective service tier for a conversation. Unlike reasoning effort, an
/// empty frame value is an explicit Fast-off override; NULL inherits.
pub async fn session_service_tier(
    store: &wisp_store::Store,
    frame_id: &str,
    profile_default: &str,
) -> String {
    match store.frame_service_tier(frame_id).await {
        Ok(Some(value)) => normalize_service_tier(&value),
        _ => normalize_service_tier(profile_default),
    }
}

/// Key for a profile, falling back to the legacy `api_key` secret for the
/// migrated "default" profile (so a not-yet-re-saved default still works).
fn key_for(id: &str) -> String {
    let k = secret_get(&secret_name(id));
    if k.is_empty() && id == "default" {
        secret_get(LEGACY_KEY_SECRET)
    } else {
        k
    }
}

pub(crate) fn codex_oauth_secret(id: &str) -> String {
    format!("codex_oauth:{id}")
}

pub(crate) fn store_codex_credentials(
    profile_id: &str,
    creds: &wisp_llm::codex_auth::CodexCredentials,
) -> Result<(), String> {
    secret_set(&secret_name(profile_id), &creds.access_token)?;
    let json = creds.to_json();
    secret_set(&codex_oauth_secret(profile_id), &json)?;
    secret_set(wisp_llm::codex_auth::SUBSCRIPTION_SECRET, &json)?;
    store_codex_account(creds)
}

pub(crate) fn store_global_codex(
    creds: &wisp_llm::codex_auth::CodexCredentials,
) -> Result<(), String> {
    secret_set(wisp_llm::codex_auth::SUBSCRIPTION_SECRET, &creds.to_json())?;
    store_codex_account(creds)
}

pub(crate) fn load_global_codex() -> Option<wisp_llm::codex_auth::CodexCredentials> {
    wisp_llm::codex_auth::CodexCredentials::from_json(&secret_get(
        wisp_llm::codex_auth::SUBSCRIPTION_SECRET,
    ))
}

/// Ordered account ids of the ChatGPT account pool (no credentials).
const CODEX_ACCOUNTS_SECRET: &str = "codex_accounts";

fn codex_account_secret(account_id: &str) -> String {
    format!("codex_account:{account_id}")
}

pub(crate) fn codex_account_ids() -> Vec<String> {
    serde_json::from_str(&secret_get(CODEX_ACCOUNTS_SECRET)).unwrap_or_default()
}

pub(crate) fn load_codex_account(
    account_id: &str,
) -> Option<wisp_llm::codex_auth::CodexCredentials> {
    wisp_llm::codex_auth::CodexCredentials::from_json(&secret_get(&codex_account_secret(
        account_id,
    )))
}

/// Every write of an account's tokens lands here too, so switching back to it
/// never restores a refresh token that rotation already invalidated.
pub(crate) fn store_codex_account(
    creds: &wisp_llm::codex_auth::CodexCredentials,
) -> Result<(), String> {
    secret_set(&codex_account_secret(&creds.account_id), &creds.to_json())?;
    let ids = codex_account_ids();
    let next = with_account_id(&ids, &creds.account_id);
    if next == ids {
        return Ok(());
    }
    secret_set(
        CODEX_ACCOUNTS_SECRET,
        &serde_json::to_string(&next).unwrap_or_default(),
    )
}

pub(crate) fn forget_codex_account(account_id: &str) -> Result<(), String> {
    let next: Vec<String> = codex_account_ids()
        .into_iter()
        .filter(|id| id != account_id)
        .collect();
    secret_set(
        CODEX_ACCOUNTS_SECRET,
        &serde_json::to_string(&next).unwrap_or_default(),
    )?;
    secret_del(&codex_account_secret(account_id))
}

/// Keep model settings, but remove every copy of the last account's tokens.
pub(crate) async fn clear_codex_sign_in(store: &wisp_store::Store) -> Result<(), String> {
    let profiles = decorated_models(store).await;
    clear_codex_secrets(&profiles, secret_del)
}

fn clear_codex_secrets(
    profiles: &[ModelProfile],
    mut delete: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    for profile in profiles.iter().filter(|profile| {
        matches!(
            profile.provider.as_str(),
            "openai_codex" | "openai-codex" | "codex"
        )
    }) {
        delete(&codex_oauth_secret(&profile.id))?;
        delete(&secret_name(&profile.id))?;
        if profile.id == "default" {
            delete(LEGACY_KEY_SECRET)?;
        }
    }
    delete(wisp_llm::codex_auth::SUBSCRIPTION_SECRET)
}

fn with_account_id(ids: &[String], account_id: &str) -> Vec<String> {
    ids.iter()
        .cloned()
        .chain((!ids.iter().any(|id| id == account_id)).then(|| account_id.to_string()))
        .collect()
}

/// Of two copies of one account, the later expiry was refreshed last and holds
/// the live refresh token.
pub(crate) fn fresher_codex(
    a: wisp_llm::codex_auth::CodexCredentials,
    b: Option<wisp_llm::codex_auth::CodexCredentials>,
) -> wisp_llm::codex_auth::CodexCredentials {
    b.filter(|b| b.account_id == a.account_id && b.expires_at_ms > a.expires_at_ms)
        .unwrap_or(a)
}

/// One Sign in with ChatGPT serves every `openai_chatgpt` model. Its refresh
/// token rotates, so the token pair lives only in the account secret; a
/// profile keeps just the latest access token (for `has_api_key`).
pub(crate) fn store_chatgpt_credentials(
    profile_id: Option<&str>,
    creds: &wisp_llm::chatgpt_auth::ChatGptCredentials,
) -> Result<(), String> {
    secret_set(
        wisp_llm::chatgpt_auth::SUBSCRIPTION_SECRET,
        &creds.to_json(),
    )?;
    match profile_id {
        Some(id) => secret_set(&secret_name(id), &creds.access_token),
        None => Ok(()),
    }
}

pub(crate) fn load_global_chatgpt() -> Option<wisp_llm::chatgpt_auth::ChatGptCredentials> {
    wisp_llm::chatgpt_auth::ChatGptCredentials::from_json(&secret_get(
        wisp_llm::chatgpt_auth::SUBSCRIPTION_SECRET,
    ))
}

/// This installation's agent id for Sign in with ChatGPT, created once.
pub(crate) fn chatgpt_host_id() -> Result<uuid::Uuid, String> {
    let saved = secret_get(wisp_llm::chatgpt_auth::HOST_ID_SECRET);
    if let Ok(id) = uuid::Uuid::parse_str(saved.trim()) {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4();
    secret_set(wisp_llm::chatgpt_auth::HOST_ID_SECRET, &id.to_string())?;
    Ok(id)
}

async fn fresh_chatgpt_access_token(id: &str, access: String) -> String {
    let Some(creds) = load_global_chatgpt() else {
        return access;
    };
    let client = crate::network::subscription_http_client("chatgpt");
    match wisp_llm::chatgpt_auth::refresh_if_due(&client, creds, wisp_llm::codex_auth::now_ms())
        .await
    {
        Ok(next) => {
            if next.access_token != access {
                if let Err(error) = store_chatgpt_credentials(Some(id), &next) {
                    tracing::warn!(target: "wisp", %error, "chatgpt token refresh could not be stored");
                }
            }
            next.access_token
        }
        Err(error) => {
            tracing::warn!(target: "wisp", %error, "chatgpt token refresh failed");
            access
        }
    }
}

pub(crate) fn xai_oauth_secret(id: &str) -> String {
    format!("xai_oauth:{id}")
}

pub(crate) fn store_xai_credentials(
    profile_id: &str,
    creds: &wisp_llm::xai_auth::XaiCredentials,
) -> Result<(), String> {
    secret_set(&secret_name(profile_id), &creds.access_token)?;
    let json = creds.to_json();
    secret_set(&xai_oauth_secret(profile_id), &json)?;
    secret_set(wisp_llm::xai_auth::SUBSCRIPTION_SECRET, &json)?;
    Ok(())
}

pub(crate) fn store_global_xai(creds: &wisp_llm::xai_auth::XaiCredentials) -> Result<(), String> {
    secret_set(wisp_llm::xai_auth::SUBSCRIPTION_SECRET, &creds.to_json())
}

pub(crate) fn load_global_xai() -> Option<wisp_llm::xai_auth::XaiCredentials> {
    wisp_llm::xai_auth::XaiCredentials::from_json(&secret_get(
        wisp_llm::xai_auth::SUBSCRIPTION_SECRET,
    ))
}

async fn fresh_xai_access_token(id: &str, access: String) -> String {
    let Some(mut creds) =
        wisp_llm::xai_auth::XaiCredentials::from_json(&secret_get(&xai_oauth_secret(id)))
    else {
        return access;
    };
    if !access.is_empty() {
        creds.access_token = access.clone();
    }
    let client = crate::network::subscription_http_client("xai");
    match wisp_llm::xai_auth::refresh_if_due(&client, creds, wisp_llm::codex_auth::now_ms()).await {
        Ok(next) => {
            if next.access_token != access {
                if let Err(error) = store_xai_credentials(id, &next) {
                    tracing::warn!(target: "wisp", %error, "xai token refresh could not be stored");
                }
            }
            next.access_token
        }
        Err(error) => {
            tracing::warn!(target: "wisp", %error, "xai token refresh failed");
            access
        }
    }
}

/// Access token for a turn. Subscription profiles refresh before the token is
/// inside the five-minute expiry window and write the rotated refresh token back.
async fn fresh_access_token(provider: &str, id: &str) -> String {
    let access = key_for(id);
    if provider == "xai_oauth" {
        return fresh_xai_access_token(id, access).await;
    }
    if provider == "openai_chatgpt" {
        return fresh_chatgpt_access_token(id, access).await;
    }
    if provider != "openai_codex" {
        return access;
    }
    let Some(stored) =
        wisp_llm::codex_auth::CodexCredentials::from_json(&secret_get(&codex_oauth_secret(id)))
    else {
        return access;
    };
    let mut creds = stored;
    if !access.is_empty() {
        creds.access_token = access.clone();
    }
    // Another model may have refreshed this account since this copy was written.
    let account = load_codex_account(&creds.account_id);
    let creds = fresher_codex(creds, account);
    let client = crate::network::subscription_http_client("codex");
    match wisp_llm::codex_auth::refresh_if_due(&client, creds, wisp_llm::codex_auth::now_ms()).await
    {
        Ok(next) => {
            if next.access_token != access {
                if let Err(error) = store_codex_credentials(id, &next) {
                    tracing::warn!(target: "wisp", %error, "codex token refresh could not be stored");
                }
            }
            next.access_token
        }
        Err(error) => {
            tracing::warn!(target: "wisp", %error, "codex token refresh failed");
            access
        }
    }
}

/// The active profile's `(provider, api_url, model, api_key)` for a turn.
pub async fn active_config(store: &wisp_store::Store) -> (String, String, String, String) {
    let profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    let Some(p) = profiles
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .or_else(|| profiles.first().cloned())
    else {
        return ("openai".into(), String::new(), String::new(), String::new());
    };
    let api_url = effective_api_url(&p);
    let access = fresh_access_token(&p.provider, &p.id).await;
    (p.provider, api_url, p.model, access)
}

pub(crate) const IMAGE_GENERATION_UNSUPPORTED: &str =
    "Image generation requires an OpenAI-compatible Images API or Gemini protocol and a non-empty model ID.";

pub(crate) fn model_id_tail(model: &str) -> &str {
    let model = model.trim();
    model.rsplit('/').next().unwrap_or(model)
}

// Shared with the UI so both sides classify model IDs identically.
pub(crate) use wisp_dto::{
    is_gemini_image_model, is_gemini_provider, is_grok_imagine_model, is_image_generation_model,
    is_video_generation_model, GEMINI_IMAGE_ASPECT_RATIOS, GEMINI_IMAGE_RESOLUTIONS,
    VIDEO_ASPECT_RATIOS, VIDEO_DURATION_MAX_SECS, VIDEO_DURATION_MIN_SECS, VIDEO_RESOLUTIONS,
};

pub(crate) const VIDEO_GENERATION_UNSUPPORTED: &str = "Video generation currently supports xAI grok-imagine-video, grok-imagine-video-1.5, and grok-imagine-video-1.5-preview.";

fn profile_is_image_model(profile: &ModelProfile) -> bool {
    profile.image_generation_capable
        || profile.use_for_image_generation
        || is_gemini_provider(&profile.provider)
        || is_image_generation_model(&profile.model)
}

fn normalize_image_role(
    profile: &mut ModelProfile,
    existing: Option<&ModelProfile>,
    restore_chat_model: bool,
) -> Result<(), String> {
    if restore_chat_model {
        if profile.use_for_image_generation
            || profile.use_for_video_generation
            || is_gemini_provider(&profile.provider)
            || is_image_generation_model(&profile.model)
            || is_video_generation_model(&profile.model)
        {
            return Err(
                "A dedicated image or video model cannot be restored as a chat model.".into(),
            );
        }
        profile.image_generation_capable = false;
        return Ok(());
    }
    profile.image_generation_capable = profile.use_for_image_generation
        || is_gemini_provider(&profile.provider)
        || is_image_generation_model(&profile.model)
        || existing.is_some_and(|old| {
            old.model.trim() == profile.model.trim() && profile_is_image_model(old)
        });
    Ok(())
}

fn normalize_image_options(profile: &mut ModelProfile) -> Result<(), String> {
    if !profile_is_image_model(profile) {
        profile.image_size.clear();
        profile.image_quality.clear();
        profile.image_aspect_ratio.clear();
        profile.image_resolution.clear();
        return Ok(());
    }
    let size = profile.image_size.trim();
    let quality = profile.image_quality.trim();
    let aspect = profile.image_aspect_ratio.trim();
    let resolution = profile.image_resolution.trim();
    if is_grok_imagine_model(&profile.model) {
        if !matches!(
            aspect,
            "" | "auto"
                | "1:1"
                | "16:9"
                | "9:16"
                | "4:3"
                | "3:4"
                | "3:2"
                | "2:3"
                | "2:1"
                | "1:2"
                | "19.5:9"
                | "9:19.5"
                | "20:9"
                | "9:20"
        ) {
            return Err("Unsupported image aspect ratio.".into());
        }
        if !matches!(resolution, "" | "1k" | "2k") {
            return Err("Unsupported image resolution.".into());
        }
        if !matches!(quality, "" | "low" | "medium") {
            return Err("Unsupported image quality.".into());
        }
        profile.image_size.clear();
        profile.image_aspect_ratio = aspect.to_string();
        profile.image_resolution = resolution.to_string();
        profile.image_quality = quality.to_string();
    } else if is_gemini_provider(&profile.provider) || is_gemini_image_model(&profile.model) {
        if !aspect.is_empty() && !GEMINI_IMAGE_ASPECT_RATIOS.contains(&aspect) {
            return Err("Unsupported image aspect ratio.".into());
        }
        let normalized_resolution = if resolution.is_empty() {
            ""
        } else {
            GEMINI_IMAGE_RESOLUTIONS
                .iter()
                .copied()
                .find(|candidate| candidate.eq_ignore_ascii_case(resolution))
                .ok_or_else(|| "Unsupported image resolution.".to_string())?
        };
        profile.image_size.clear();
        profile.image_quality.clear();
        profile.image_aspect_ratio = aspect.to_string();
        profile.image_resolution = normalized_resolution.to_string();
    } else {
        if !matches!(size, "" | "auto" | "1024x1024" | "1536x1024" | "1024x1536") {
            return Err("Unsupported image size.".into());
        }
        if !matches!(quality, "" | "auto" | "low" | "medium" | "high") {
            return Err("Unsupported image quality.".into());
        }
        profile.image_size = size.to_string();
        profile.image_quality = quality.to_string();
        profile.image_aspect_ratio.clear();
        profile.image_resolution.clear();
    }
    Ok(())
}

pub(crate) fn supports_image_generation(provider: &str, model: &str) -> bool {
    (matches!(
        provider.trim(),
        "openai" | "openai_compatible" | "openai_responses" | "openai-responses" | "responses"
    ) || is_gemini_provider(provider))
        && !model.trim().is_empty()
}

/// Out-of-range or unknown video options are dropped back to the tool
/// defaults rather than rejected, so a stale form value cannot wedge a save.
fn normalize_video_options(profile: &mut ModelProfile) {
    if !is_video_generation_model(&profile.model) {
        profile.video_duration_secs = None;
        profile.video_aspect_ratio = None;
        profile.video_resolution = None;
        return;
    }
    profile.video_duration_secs = profile
        .video_duration_secs
        .map(|value| value.clamp(VIDEO_DURATION_MIN_SECS, VIDEO_DURATION_MAX_SECS));
    profile.video_aspect_ratio = profile
        .video_aspect_ratio
        .take()
        .map(|value| value.trim().to_string())
        .filter(|value| VIDEO_ASPECT_RATIOS.contains(&value.as_str()));
    profile.video_resolution = profile
        .video_resolution
        .take()
        .map(|value| value.trim().to_string())
        .filter(|value| VIDEO_RESOLUTIONS.contains(&value.as_str()));
}

pub(crate) fn supports_video_generation(provider: &str, model: &str) -> bool {
    matches!(
        provider.trim(),
        "openai" | "openai_compatible" | "openai_responses" | "openai-responses" | "responses"
    ) && is_video_generation_model(model)
}

fn is_chat_model(p: &ModelProfile) -> bool {
    !profile_is_image_model(p) && !is_video_generation_model(&p.model)
}

fn is_default_chat_model(p: &ModelProfile) -> bool {
    is_chat_model(p) && !p.use_for_expert
}

pub(crate) async fn expert_profiles(store: &wisp_store::Store) -> Vec<ModelProfile> {
    ensure(store)
        .await
        .into_iter()
        .filter(|profile| profile.use_for_expert && is_chat_model(profile))
        .collect()
}

/// Match the WebView composer: only the built-in OpenAI chat transports expose Fast.
pub(crate) fn supports_fast_service_tier(p: &ModelProfile) -> bool {
    is_chat_model(p)
        && matches!(
            p.provider.trim(),
            "openai"
                | "openai_responses"
                | "openai-responses"
                | "responses"
                | "openai_codex"
                | "openai-codex"
                | "codex"
        )
}

fn can_describe_images(p: &ModelProfile) -> bool {
    is_chat_model(p) && p.supports_vision
}

fn can_generate_images(p: &ModelProfile) -> bool {
    profile_is_image_model(p) && supports_image_generation(&p.provider, &p.model)
}

fn can_generate_videos(p: &ModelProfile) -> bool {
    supports_video_generation(&p.provider, &p.model)
}

async fn vision_id(store: &wisp_store::Store, profiles: &[ModelProfile]) -> Option<String> {
    let want = store
        .get_setting(VISION_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    profiles
        .iter()
        .find(|p| p.id == want && can_describe_images(p))
        .or_else(|| profiles.iter().find(|p| can_describe_images(p)))
        .map(|p| p.id.clone())
}

async fn image_generation_id(
    store: &wisp_store::Store,
    profiles: &[ModelProfile],
) -> Option<String> {
    let want = store
        .get_setting(IMAGE_GENERATION_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    profiles
        .iter()
        .find(|p| p.id == want && can_generate_images(p))
        .map(|p| p.id.clone())
}

/// The assigned vision profile's `(provider, api_url, model, api_key,
/// max_tokens, reasoning_effort, service_tier, user_agent, send_user_agent, send_session_id, session_header_name)`, if configured.
pub async fn vision_config(
    store: &wisp_store::Store,
) -> Option<(
    String,
    String,
    String,
    String,
    u64,
    String,
    String,
    String,
    bool,
    Option<bool>,
    String,
)> {
    let profiles = ensure(store).await;
    let id = vision_id(store, &profiles).await?;
    let p = profiles.iter().find(|p| p.id == id)?.clone();
    let api_url = effective_api_url(&p);
    Some((
        p.provider.clone(),
        api_url,
        p.model.clone(),
        fresh_access_token(&p.provider, &p.id).await,
        p.max_tokens,
        p.reasoning_effort.clone(),
        p.service_tier.clone(),
        p.user_agent.clone(),
        p.send_user_agent,
        p.send_session_id,
        p.session_header_name.clone(),
    ))
}

/// The explicitly assigned image-generation profile.
/// Unlike vision, image generation has no implicit fallback: no assignment
/// means the Scientific Illustrator deliberately uses SVG.
pub async fn image_generation_config(
    store: &wisp_store::Store,
) -> Option<(String, String, String, ImageGenerationOptions)> {
    let profiles = ensure(store).await;
    let id = image_generation_id(store, &profiles).await?;
    let p = profiles.iter().find(|p| p.id == id)?;
    Some((
        effective_api_url(p),
        p.model.clone(),
        key_for(&p.id),
        ImageGenerationOptions {
            provider: p.provider.clone(),
            user_agent: p.user_agent.clone(),
            send_user_agent: p.send_user_agent,
            send_session_id: p.send_session_id,
            session_header_name: p.session_header_name.clone(),
            size: p.image_size.clone(),
            quality: p.image_quality.clone(),
            aspect_ratio: p.image_aspect_ratio.clone(),
            resolution: p.image_resolution.clone(),
        },
    ))
}

async fn video_generation_id(
    store: &wisp_store::Store,
    profiles: &[ModelProfile],
) -> Option<String> {
    let want = store
        .get_setting(VIDEO_GENERATION_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    profiles
        .iter()
        .find(|p| p.id == want && can_generate_videos(p))
        .map(|p| p.id.clone())
}

/// The explicitly assigned video-generation profile. Like image generation,
/// there is no implicit fallback: no assignment means no `generate_video`
/// tool is injected into the turn.
pub async fn video_generation_config(
    store: &wisp_store::Store,
) -> Option<(String, String, String, VideoGenerationOptions)> {
    let profiles = ensure(store).await;
    let id = video_generation_id(store, &profiles).await?;
    let p = profiles.iter().find(|p| p.id == id)?;
    let defaults = VideoGenerationOptions::default();
    Some((
        effective_api_url(p),
        p.model.clone(),
        key_for(&p.id),
        VideoGenerationOptions {
            user_agent: p.user_agent.clone(),
            send_user_agent: p.send_user_agent,
            send_session_id: p.send_session_id,
            session_header_name: p.session_header_name.clone(),
            duration_secs: p.video_duration_secs.unwrap_or(defaults.duration_secs),
            aspect_ratio: p
                .video_aspect_ratio
                .clone()
                .unwrap_or(defaults.aspect_ratio),
            resolution: p.video_resolution.clone().unwrap_or(defaults.resolution),
        },
    ))
}

/// Update the active profile's provider/api_url/model/label. The classic Settings
/// form now edits whichever model is active, rather than a single global config.
pub async fn set_active_fields(
    store: &wisp_store::Store,
    provider: &str,
    api_url: &str,
    model: &str,
    label: &str,
) -> Result<(), String> {
    let mut profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    if let Some(p) = profiles.iter_mut().find(|p| p.id == id) {
        let current_api_url = effective_api_url(p);
        p.provider = provider.to_string();
        if current_api_url != api_url.trim() {
            p.api_url = api_url.to_string();
            p.endpoint_suffix.clear();
        }
        p.model = model.to_string();
        let alias = label.trim();
        p.label = if alias.is_empty() {
            model.to_string()
        } else {
            alias.to_string()
        };
    }
    save_raw(store, &profiles).await
}

/// Display alias for the active profile (shown in the composer picker).
pub async fn active_label(store: &wisp_store::Store) -> String {
    let profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    profiles
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.label.clone())
        .unwrap_or_default()
}

/// Per-model advanced LLM options for the active profile, falling back to
/// legacy global store keys when a profile has no values yet.
pub async fn active_llm_advanced(
    store: &wisp_store::Store,
) -> (u64, String, String, String, bool, Option<bool>, String) {
    let profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    if let Some(p) = profiles.iter().find(|p| p.id == id) {
        let mut max_tokens = p.max_tokens;
        let mut reasoning_effort = p.reasoning_effort.clone();
        if max_tokens == 0 {
            max_tokens = store
                .get_setting("max_tokens")
                .await
                .ok()
                .flatten()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
        if reasoning_effort.is_empty() {
            reasoning_effort = store
                .get_setting("reasoning_effort")
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
        }
        return (
            max_tokens,
            reasoning_effort,
            p.service_tier.clone(),
            p.user_agent.clone(),
            p.send_user_agent,
            p.send_session_id,
            p.session_header_name.clone(),
        );
    }
    let max_tokens = store
        .get_setting("max_tokens")
        .await
        .ok()
        .flatten()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let reasoning_effort = store
        .get_setting("reasoning_effort")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    (
        max_tokens,
        reasoning_effort,
        String::new(),
        String::new(),
        true,
        None,
        String::new(),
    )
}

/// Subscription profiles have no editable context window (Wisp owns the
/// endpoint), so the stored value is only the sign-in default. Resolve the
/// ceiling from the provider instead: the ChatGPT backend serves Codex models
/// with its own 272k limit, the other subscriptions ride the public API and
/// take its catalog window.
fn with_subscription_window(mut profile: ModelProfile) -> ModelProfile {
    let window = match profile.provider.trim() {
        // ponytail: one Codex ceiling; per-model (e.g. codex-spark 128k) if it ever matters.
        "openai_codex" => Some(wisp_llm::codex_auth::CONTEXT_WINDOW),
        p if is_subscription_provider(p) => {
            crate::model_catalog::lookup(&profile.provider, &profile.api_url, &profile.model)
                .map(|entry| entry.c)
        }
        _ => None,
    };
    if let Some(window) = window {
        profile.context_window = window;
    }
    profile
}

fn effective_context_window(profile: &ModelProfile) -> u64 {
    let value = if profile.context_window >= 4_096 {
        profile.context_window
    } else {
        DEFAULT_CONTEXT_WINDOW
    };
    // Catalog ceiling: an over-declared window defeats compaction, so clamp to
    // the model's documented limit (exact id match; unknown models untouched).
    match crate::model_catalog::lookup(&profile.provider, &profile.api_url, &profile.model) {
        Some(entry) => value.min(entry.c),
        None => value,
    }
}

/// Clamp `context_window`/`max_tokens` to the model's catalog ceilings.
/// `max_tokens = 0` means "unset" and is left alone.
fn clamp_to_catalog(profile: &mut ModelProfile) {
    if !is_chat_model(profile) {
        return;
    }
    if let Some(entry) =
        crate::model_catalog::lookup(&profile.provider, &profile.api_url, &profile.model)
    {
        profile.context_window = profile.context_window.min(entry.c);
        profile.max_tokens = profile.max_tokens.min(entry.o);
    }
}

/// Context capacity for the active HTTP model.
pub async fn active_context_window(store: &wisp_store::Store) -> u64 {
    if let Some(window) = crate::magpie::context_window() {
        return window;
    }
    let profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    profiles
        .iter()
        .find(|profile| profile.id == id)
        .map(effective_context_window)
        .unwrap_or(DEFAULT_CONTEXT_WINDOW)
}

/// Context capacity for a concrete HTTP model profile.
pub async fn profile_context_window(store: &wisp_store::Store, id: &str) -> Option<u64> {
    if let Some(window) = crate::magpie::context_window() {
        return Some(window);
    }
    ensure(store)
        .await
        .iter()
        .find(|profile| profile.id == id && is_chat_model(profile))
        .map(effective_context_window)
}

/// Full LLM config for one profile id: (provider, api_url, model, api_key,
/// max_tokens, reasoning_effort, service_tier, user_agent, send_user_agent, send_session_id, session_header_name). None when absent.
pub async fn profile_llm(
    store: &wisp_store::Store,
    id: &str,
) -> Option<(
    String,
    String,
    String,
    String,
    u64,
    String,
    String,
    String,
    bool,
    Option<bool>,
    String,
)> {
    let profiles = ensure(store).await;
    let p = profiles.iter().find(|p| p.id == id)?;
    if !is_chat_model(p) {
        return None;
    }
    Some((
        p.provider.clone(),
        effective_api_url(p),
        p.model.clone(),
        fresh_access_token(&p.provider, &p.id).await,
        p.max_tokens,
        p.reasoning_effort.clone(),
        p.service_tier.clone(),
        p.user_agent.clone(),
        p.send_user_agent,
        p.send_session_id,
        p.session_header_name.clone(),
    ))
}

pub(crate) async fn profile_owned(store: &wisp_store::Store, id: &str) -> Option<ModelProfile> {
    ensure(store)
        .await
        .into_iter()
        .find(|profile| profile.id == id)
}

/// Stored key for a specific profile id, or None when the profile does not
/// exist. The returned string may still be empty when the profile has no key.
pub async fn profile_key(store: &wisp_store::Store, id: &str) -> Option<String> {
    let profiles = ensure(store).await;
    profiles.iter().any(|p| p.id == id).then(|| key_for(id))
}

/// Whether the active profile has a key stored (for `get_settings`).
pub async fn active_has_key(store: &wisp_store::Store) -> bool {
    let profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    !key_for(&id).is_empty()
}

pub async fn active_supports_vision(store: &wisp_store::Store) -> bool {
    supports_vision(store, None).await
}

pub async fn supports_vision(store: &wisp_store::Store, profile_id: Option<&str>) -> bool {
    let profiles = ensure(store).await;
    let id = match profile_id.filter(|id| profiles.iter().any(|profile| profile.id == *id)) {
        Some(id) => id.to_string(),
        None => active_id(store, &profiles).await,
    };
    profiles
        .iter()
        .find(|p| p.id == id)
        .is_some_and(can_describe_images)
}

/// Profiles with `has_api_key`/`active` filled in, for the UI.
async fn decorated(store: &wisp_store::Store) -> Vec<ModelProfile> {
    let profiles = ensure(store).await;
    let id = active_id(store, &profiles).await;
    let vision = vision_id(store, &profiles).await;
    let image_generation = image_generation_id(store, &profiles).await;
    let video_generation = video_generation_id(store, &profiles).await;
    profiles
        .into_iter()
        .map(|mut p| {
            p.image_generation_capable = profile_is_image_model(&p);
            p.has_api_key = !key_for(&p.id).is_empty();
            p.active = p.id == id;
            p.use_for_vision = vision.as_deref() == Some(p.id.as_str());
            p.use_for_image_generation = image_generation.as_deref() == Some(p.id.as_str());
            p.use_for_video_generation = video_generation.as_deref() == Some(p.id.as_str());
            p
        })
        .collect()
}

pub(crate) async fn decorated_models(store: &wisp_store::Store) -> Vec<ModelProfile> {
    decorated(store).await
}

/// Profiles a specialist may bind (the Settings specialist model picker list).
pub(crate) async fn chat_profiles(store: &wisp_store::Store) -> Vec<ModelProfile> {
    ensure(store)
        .await
        .into_iter()
        .filter(is_chat_model)
        .collect()
}

pub(crate) async fn delegation_profiles(store: &wisp_store::Store) -> Vec<ModelProfile> {
    decorated(store)
        .await
        .into_iter()
        .filter(is_default_chat_model)
        .collect()
}

/// Random id for a new profile, never handed out again. `remove_model` leaves
/// Specialist `model_id`s, reviewer backends and per-session model choices
/// naming the old id; a recycled id would silently rebind them to an unrelated
/// profile. Ids are opaque, so legacy `m{n}` and `default` profiles still work.
fn fresh_id(existing: &[ModelProfile]) -> String {
    loop {
        let id = format!("m-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        if !existing.iter().any(|p| p.id == id) {
            return id;
        }
    }
}

#[tauri::command]
pub async fn list_models(state: State<'_, crate::AppState>) -> Result<Vec<ModelProfile>, String> {
    Ok(decorated(&state.store).await)
}

#[tauri::command]
pub async fn get_session_model(
    state: State<'_, crate::AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: String,
) -> Result<String, String> {
    let project = state.require_active(window.label())?;
    if state
        .store
        .frame_project_id(&session_id)
        .await
        .map_err(|error| error.to_string())?
        .as_deref()
        != Some(project.id.as_str())
    {
        return Err("Session not found".into());
    }
    session_model_label(&state.store, &session_id).await
}

/// What `get_session_model` reports for a conversation already checked to
/// belong to the window's project.
pub(crate) async fn session_model_label(
    store: &wisp_store::Store,
    session_id: &str,
) -> Result<String, String> {
    // ACP-bound frames run through the agent, not an HTTP model. Return the
    // agent's label under an `acp:` marker so message badges don't fall back
    // to the active HTTP model.
    if let Some(agent) = crate::acp::session_agent_id(store, session_id).await? {
        let label = crate::acp::profile_label(store, &agent)
            .await
            .unwrap_or(agent);
        return Ok(format!("acp:{label}"));
    }
    Ok(session_profile_id(store, session_id).await)
}

#[tauri::command]
pub async fn get_session_reasoning_effort(
    state: State<'_, crate::AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: String,
) -> Result<Option<String>, String> {
    let project = state.require_active(window.label())?;
    if state
        .store
        .frame_project_id(&session_id)
        .await
        .map_err(|error| error.to_string())?
        .as_deref()
        != Some(project.id.as_str())
    {
        return Err("Session not found".into());
    }
    state
        .store
        .frame_reasoning_effort(&session_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_session_service_tier(
    state: State<'_, crate::AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: String,
) -> Result<Option<String>, String> {
    let project = state.require_active(window.label())?;
    if state
        .store
        .frame_project_id(&session_id)
        .await
        .map_err(|error| error.to_string())?
        .as_deref()
        != Some(project.id.as_str())
    {
        return Err("Session not found".into());
    }
    state
        .store
        .frame_service_tier(&session_id)
        .await
        .map_err(|error| error.to_string())
}

/// Upsert a profile. An empty `id` creates a new one; a non-empty `key` updates
/// the keyring (a blank key leaves the stored one untouched).
#[tauri::command]
pub async fn save_model(
    state: State<'_, crate::AppState>,
    mut profile: ModelProfile,
    key: Option<String>,
    use_for_vision: Option<bool>,
    use_for_image_generation: Option<bool>,
    use_for_video_generation: Option<bool>,
    restore_chat_model: Option<bool>,
) -> Result<Vec<ModelProfile>, String> {
    // Explicit top-level param: the flag nested inside `profile` was observed
    // arriving as false through the webview IPC boundary, losing the
    // assignment on save (#131 follow-up).
    let assign_vision = use_for_vision.unwrap_or(profile.use_for_vision);
    let assign_image_generation =
        use_for_image_generation.unwrap_or(profile.use_for_image_generation);
    let assign_video_generation =
        use_for_video_generation.unwrap_or(profile.use_for_video_generation);
    profile.use_for_vision = assign_vision;
    profile.use_for_image_generation = assign_image_generation;
    profile.use_for_video_generation = assign_video_generation;
    let result = save_model_profile(
        &state.store,
        profile,
        key.as_deref(),
        restore_chat_model.unwrap_or(false),
    )
    .await?;
    crate::clear_idle_agents(&state).await;
    Ok(result)
}

/// Endpoint-reported effort names, kept only when they look like effort
/// identifiers (`high`, `x-high`), deduplicated and bounded.
fn sanitized_efforts(efforts: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for effort in efforts.iter().map(|effort| effort.trim()) {
        let valid = (1..=32).contains(&effort.len())
            && effort.as_bytes()[0].is_ascii_lowercase()
            && effort
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
        if valid && kept.len() < 16 && !kept.iter().any(|known| known == effort) {
            kept.push(effort.to_string());
        }
    }
    kept
}

/// Whether the default that `active_id` would resolve to, ignoring the
/// profile being saved, can already run a turn.
fn has_usable_default(profiles: &[ModelProfile], active: &str, saving_id: &str) -> bool {
    let others = || profiles.iter().filter(|p| p.id != saving_id);
    others()
        .find(|p| p.id == active && is_chat_model(p))
        .or_else(|| others().find(|p| is_default_chat_model(p)))
        .is_some_and(profile_is_configured)
}

// Keep the persistence path independent of Tauri so role transitions and
// failed saves can be exercised against a temporary store.
async fn save_model_profile(
    store: &wisp_store::Store,
    mut profile: ModelProfile,
    key: Option<&str>,
    restore_chat_model: bool,
) -> Result<Vec<ModelProfile>, String> {
    let assign_vision = profile.use_for_vision;
    let assign_image_generation = profile.use_for_image_generation;
    let assign_video_generation = profile.use_for_video_generation;
    if assign_image_generation && assign_video_generation {
        return Err("Choose either image or video generation for a model profile.".into());
    }
    let mut profiles = ensure(store).await;
    if profile.model.trim().is_empty() {
        return Err("Model is required.".into());
    }
    if profile.api_url.trim().is_empty() {
        return Err("API URL is required.".into());
    }
    profile.api_url = profile.api_url.trim().trim_end_matches('/').to_string();
    profile.endpoint_suffix = normalize_endpoint_suffix(&profile.endpoint_suffix)?;
    profile.service_tier = normalize_service_tier(&profile.service_tier);
    profile.endpoint_efforts = sanitized_efforts(&profile.endpoint_efforts);
    profile.user_agent = wisp_llm::provider::normalize_user_agent(&profile.user_agent)?;
    profile.session_header_name =
        wisp_llm::provider::normalize_session_header_name(&profile.session_header_name)?;
    let proxy_url = match profile.proxy_url.take() {
        Some(value) => crate::network::normalize_proxy("Model API proxy", &value)?,
        None => endpoint_proxy(&profiles, &profile).unwrap_or_default(),
    };
    profile.proxy_url = (!proxy_url.is_empty()).then_some(proxy_url);
    let existing = profiles.iter().find(|old| old.id == profile.id);
    let newly_reserved = profile.use_for_expert && !existing.is_some_and(|old| old.use_for_expert);
    normalize_image_role(&mut profile, existing, restore_chat_model)?;
    if profile.use_for_expert && !is_chat_model(&profile) {
        return Err("Expert consultation requires a chat model.".into());
    }
    if assign_vision && !can_describe_images(&profile) {
        return Err("Image analysis requires an API model marked as vision-capable.".into());
    }
    if assign_image_generation && !can_generate_images(&profile) {
        return Err(IMAGE_GENERATION_UNSUPPORTED.into());
    }
    if assign_video_generation && !can_generate_videos(&profile) {
        return Err(VIDEO_GENERATION_UNSUPPORTED.into());
    }
    normalize_image_options(&mut profile)?;
    normalize_video_options(&mut profile);
    clamp_to_catalog(&mut profile);
    if profile.label.trim().is_empty() {
        profile.label = profile.model.clone();
    }
    if profile.id.trim().is_empty() {
        profile.id = fresh_id(&profiles);
    }
    let id = profile.id.clone();
    let api_url = profile.api_url.clone();
    let shared_proxy =
        (!is_subscription_provider(&profile.provider)).then(|| profile.proxy_url.clone());
    let is_new = !profiles.iter().any(|p| p.id == id);
    if !is_chat_model(&profile) && !profiles.iter().any(|p| p.id != id && is_chat_model(p)) {
        return Err("At least one chat model is required.".into());
    }
    if !is_default_chat_model(&profile)
        && !profiles
            .iter()
            .any(|p| p.id != id && is_default_chat_model(p))
    {
        return Err(
            "Keep at least one everyday chat model before reserving an expert model.".into(),
        );
    }
    if let Some(existing) = profiles.iter_mut().find(|p| p.id == id) {
        *existing = profile;
    } else {
        profiles.push(profile);
    }
    // One route per endpoint: every model on it follows the saved choice.
    if let Some(proxy_url) = shared_proxy {
        for sibling in profiles.iter_mut().filter(|p| {
            !is_subscription_provider(&p.provider) && same_endpoint(&p.api_url, &api_url)
        }) {
            sibling.proxy_url = proxy_url.clone();
        }
    }
    let mut assignments = Vec::new();
    for (setting, assign) in [
        (VISION_KEY, assign_vision),
        (IMAGE_GENERATION_KEY, assign_image_generation),
        (VIDEO_GENERATION_KEY, assign_video_generation),
    ] {
        let current = store
            .get_setting(setting)
            .await
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let value = if assign {
            id.clone()
        } else if current == id
            && (setting != VISION_KEY
                || !profiles
                    .iter()
                    .any(|p| can_describe_images(p) && p.id != id))
        {
            String::new()
        } else {
            current
        };
        assignments.push((setting, value));
    }
    let mut active = store
        .get_setting(ACTIVE_KEY)
        .await
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    // Adding a model never replaces a usable default: it becomes the default
    // only when there is none yet (for example the fresh-install placeholder).
    // Restoring an existing chat profile does not change the current default.
    if is_new
        && !has_usable_default(&profiles, &active, &id)
        && profiles
            .iter()
            .any(|p| p.id == id && is_default_chat_model(p))
    {
        active = id.clone();
    } else if active == id
        && (newly_reserved || !profiles.iter().any(|p| p.id == id && is_chat_model(p)))
    {
        active = profiles
            .iter()
            .find(|p| is_default_chat_model(p))
            .map(|p| p.id.clone())
            .unwrap_or_default();
    }
    assignments.push((ACTIVE_KEY, active));
    assignments.push((
        PROFILES_KEY,
        serde_json::to_string(&profiles).map_err(|error| error.to_string())?,
    ));
    // A keyring failure must not publish the role change. Role recovery with
    // a blank key keeps the existing credentials, as with any ordinary edit.
    store_profile_key(&id, key, &api_url, &profiles)?;
    let settings: Vec<_> = assignments
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    store
        .set_global_settings(&settings)
        .await
        .map_err(|error| error.to_string())?;
    Ok(decorated(store).await)
}

#[tauri::command]
pub async fn remove_model(
    state: State<'_, crate::AppState>,
    id: String,
) -> Result<Vec<ModelProfile>, String> {
    let mut profiles = ensure(&state.store).await;
    if profiles
        .iter()
        .filter(|p| p.id != id && is_default_chat_model(p))
        .count()
        == 0
    {
        return Err("At least one everyday chat model is required.".into());
    }
    profiles.retain(|p| p.id != id);
    save_raw(&state.store, &profiles).await?;
    let _ = secret_del(&secret_name(&id));
    let _ = secret_del(&codex_oauth_secret(&id));
    let _ = secret_del(&xai_oauth_secret(&id));
    // If we removed the active profile, fall back to the first remaining one.
    let cur = state
        .store
        .get_setting(ACTIVE_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if cur == id {
        if let Some(first) = profiles.iter().find(|p| is_default_chat_model(p)) {
            let _ = state.store.set_setting(ACTIVE_KEY, &first.id).await;
        }
    }
    let image_generation = state
        .store
        .get_setting(IMAGE_GENERATION_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if image_generation == id {
        let _ = state.store.set_setting(IMAGE_GENERATION_KEY, "").await;
    }
    let video_generation = state
        .store
        .get_setting(VIDEO_GENERATION_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if video_generation == id {
        let _ = state.store.set_setting(VIDEO_GENERATION_KEY, "").await;
    }
    crate::clear_idle_agents(&state).await;
    Ok(decorated(&state.store).await)
}

/// Reorder `profiles` to match `ids`. Profiles missing from `ids` keep their
/// existing relative order at the end, so a stale client list can never drop a
/// model — it just falls through unmoved. sort_by_key is stable, which is what
/// makes the usize::MAX tail preserve order.
fn reordered(mut profiles: Vec<ModelProfile>, ids: &[String]) -> Vec<ModelProfile> {
    profiles.sort_by_key(|p| ids.iter().position(|id| id == &p.id).unwrap_or(usize::MAX));
    profiles
}

#[tauri::command]
pub async fn reorder_models(
    state: State<'_, crate::AppState>,
    ids: Vec<String>,
) -> Result<Vec<ModelProfile>, String> {
    let profiles = reordered(ensure(&state.store).await, &ids);
    save_raw(&state.store, &profiles).await?;
    Ok(decorated(&state.store).await)
}

async fn ensure_chat_profile(store: &wisp_store::Store, id: &str) -> Result<(), String> {
    match ensure(store).await.iter().find(|p| p.id == id) {
        None => Err("Unknown model.".into()),
        Some(p) if !is_chat_model(p) => {
            Err("Image or video generation models cannot be used for chat.".into())
        }
        Some(_) => Ok(()),
    }
}

/// Bind one conversation to chat profile `id`. Its next turn rebuilds the
/// agent with that model; a turn already running keeps the one it started on.
pub(crate) async fn set_session_model(
    state: &crate::AppState,
    session_id: &str,
    id: &str,
) -> Result<(), String> {
    ensure_chat_profile(&state.store, id).await?;
    if crate::acp::session_agent_id(&state.store, session_id)
        .await?
        .is_some()
    {
        return Err("Start a new conversation to switch away from this ACP Agent".into());
    }
    let (project, scope) =
        crate::exploration_commands::working_project_for_frame(state, session_id).await?;
    let _activity = state.begin_project_activity(&project.id)?;
    let _project_write_locked = crate::exploration_commands::conversation_project_write_locked(
        &state.store,
        &scope,
        Some(session_id),
    )
    .await?;
    state
        .store
        .set_frame_model(session_id, &project.id, id)
        .await
        .map_err(|error| error.to_string())?;
    crate::clear_session_agent(state, session_id).await;
    Ok(())
}

#[tauri::command]
pub async fn set_active_model(
    state: State<'_, crate::AppState>,
    _window: crate::workspace_surface::WorkspaceSurface,
    id: String,
    session_id: Option<String>,
) -> Result<Vec<ModelProfile>, String> {
    if let Some(session_id) = session_id.filter(|value| !value.is_empty()) {
        set_session_model(&state, &session_id, &id).await?;
    } else {
        ensure_chat_profile(&state.store, &id).await?;
        state
            .store
            .set_setting(ACTIVE_KEY, &id)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(decorated(&state.store).await)
}

#[tauri::command]
pub async fn set_session_reasoning_effort(
    state: State<'_, crate::AppState>,
    effort: String,
    session_id: String,
) -> Result<(), String> {
    let effort = effort.trim();
    if !effort.is_empty()
        && !matches!(
            effort,
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
        )
        && !crate::magpie::supports_effort(effort)
    {
        return Err("Unknown reasoning effort.".into());
    }
    let (project, scope) =
        crate::exploration_commands::working_project_for_frame(&state, &session_id).await?;
    let _activity = state.begin_project_activity(&project.id)?;
    let _project_write_locked = crate::exploration_commands::conversation_project_write_locked(
        &state.store,
        &scope,
        Some(&session_id),
    )
    .await?;
    // Empty effort clears the override: the session inherits the bound model
    // profile again instead of pinning "provider default" forever.
    let override_value = if effort.is_empty() {
        None
    } else {
        Some(effort)
    };
    state
        .store
        .set_frame_reasoning_effort(&session_id, &project.id, override_value)
        .await
        .map_err(|error| error.to_string())?;
    crate::clear_session_agent(&state, &session_id).await;
    Ok(())
}

/// Global default subagent model: a chat profile id, or "" when subagents
/// follow the conversation.
#[tauri::command]
pub async fn get_subagent_model(state: State<'_, crate::AppState>) -> Result<String, String> {
    Ok(global_subagent_model_id(&state.store).await)
}

#[tauri::command]
pub async fn set_subagent_model(
    state: State<'_, crate::AppState>,
    id: String,
) -> Result<String, String> {
    let id = id.trim().to_string();
    if id.is_empty() {
        state
            .store
            .delete_setting(SUBAGENT_MODEL_KEY)
            .await
            .map_err(|error| error.to_string())?;
        return Ok(String::new());
    }
    ensure_chat_profile(&state.store, &id).await?;
    state
        .store
        .set_setting(SUBAGENT_MODEL_KEY, &id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(id)
}

/// Per-conversation subagent model override: `None` follows the global
/// default, `Some("")` follows this conversation's model, otherwise a profile id.
#[tauri::command]
pub async fn get_session_subagent_model(
    state: State<'_, crate::AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: String,
) -> Result<Option<String>, String> {
    let project = state.require_active(window.label())?;
    if state
        .store
        .frame_project_id(&session_id)
        .await
        .map_err(|error| error.to_string())?
        .as_deref()
        != Some(project.id.as_str())
    {
        return Err("Session not found".into());
    }
    session_subagent_model_override(&state.store, &session_id).await
}

/// What `get_session_subagent_model` reports for a conversation already
/// checked to belong to the window's project.
pub(crate) async fn session_subagent_model_override(
    store: &wisp_store::Store,
    session_id: &str,
) -> Result<Option<String>, String> {
    let value = store
        .frame_subagent_model(session_id)
        .await
        .map_err(|error| error.to_string())?;
    // A deleted profile reads as "no override" so the menu does not show a
    // choice the backend will not honour.
    match value.as_deref() {
        Some("") | None => Ok(value),
        Some(id) => Ok(ensure_chat_profile(store, id)
            .await
            .is_ok()
            .then(|| id.to_string())),
    }
}

#[tauri::command]
pub async fn set_session_subagent_model(
    state: State<'_, crate::AppState>,
    model_id: Option<String>,
    session_id: String,
) -> Result<(), String> {
    let normalized = match model_id.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(String::new()),
        Some(id) => {
            ensure_chat_profile(&state.store, id).await?;
            Some(id.to_string())
        }
    };
    let (project, scope) =
        crate::exploration_commands::working_project_for_frame(&state, &session_id).await?;
    let _activity = state.begin_project_activity(&project.id)?;
    let _project_write_locked = crate::exploration_commands::conversation_project_write_locked(
        &state.store,
        &scope,
        Some(&session_id),
    )
    .await?;
    state
        .store
        .set_frame_subagent_model(&session_id, &project.id, normalized.as_deref())
        .await
        .map_err(|error| error.to_string())?;
    // The delegate_tasks schema and policy are rebuilt from the frame on the
    // next turn; drop the cached agent so the new default is picked up.
    crate::clear_session_agent(&state, &session_id).await;
    Ok(())
}

#[tauri::command]
pub async fn set_session_service_tier(
    state: State<'_, crate::AppState>,
    service_tier: Option<String>,
    session_id: String,
) -> Result<(), String> {
    let normalized = match service_tier.as_deref().map(str::trim) {
        None => None,
        Some("") | Some("default") => Some(String::new()),
        Some("priority") | Some("fast") => Some("priority".into()),
        Some(_) => return Err("Unknown service tier.".into()),
    };
    let (project, scope) =
        crate::exploration_commands::working_project_for_frame(&state, &session_id).await?;
    let _activity = state.begin_project_activity(&project.id)?;
    let _project_write_locked = crate::exploration_commands::conversation_project_write_locked(
        &state.store,
        &scope,
        Some(&session_id),
    )
    .await?;
    state
        .store
        .set_frame_service_tier(&session_id, &project.id, normalized.as_deref())
        .await
        .map_err(|error| error.to_string())?;
    crate::clear_session_agent(&state, &session_id).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subagent_model_resolves_override_then_global_default_then_conversation() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_models_subagent_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        save_raw(
            &store,
            &[
                test_profile("strong", "strong", "model-strong"),
                test_profile("cheap", "cheap", "model-cheap"),
                test_profile("other", "other", "model-other"),
            ],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "strong").await.unwrap();
        store
            .create_frame("chat", "p", "OPERON", "strong")
            .await
            .unwrap();
        store
            .create_frame("child", "p", "OPERON", "strong")
            .await
            .unwrap();

        // Nothing configured: subagents follow the conversation.
        assert_eq!(global_subagent_model_id(&store).await, "");
        assert_eq!(subagent_profile_id(&store, "chat").await, "strong");

        // The global default outranks the conversation model.
        store
            .set_setting(SUBAGENT_MODEL_KEY, "cheap")
            .await
            .unwrap();
        assert_eq!(subagent_profile_id(&store, "chat").await, "cheap");

        // A per-conversation profile outranks the global default; "" means
        // "follow this conversation" even while a global default is set.
        store
            .set_frame_subagent_model("chat", "p", Some("other"))
            .await
            .unwrap();
        assert_eq!(subagent_profile_id(&store, "chat").await, "other");
        store
            .set_frame_subagent_model("chat", "p", Some(""))
            .await
            .unwrap();
        assert_eq!(subagent_profile_id(&store, "chat").await, "strong");

        // Deleted bindings fall through instead of resolving to nothing.
        store
            .set_frame_subagent_model("chat", "p", Some("gone"))
            .await
            .unwrap();
        assert_eq!(subagent_profile_id(&store, "chat").await, "cheap");
        store.set_setting(SUBAGENT_MODEL_KEY, "gone").await.unwrap();
        assert_eq!(global_subagent_model_id(&store).await, "");
        assert_eq!(subagent_profile_id(&store, "chat").await, "strong");

        // Dispatch binding: the worker model drops the parent's effort/tier
        // overrides; `inherit` copies them along with the parent's model.
        store
            .set_setting(SUBAGENT_MODEL_KEY, "cheap")
            .await
            .unwrap();
        store
            .set_frame_subagent_model("chat", "p", None)
            .await
            .unwrap();
        store
            .set_frame_reasoning_effort("chat", "p", Some("high"))
            .await
            .unwrap();
        store
            .set_frame_service_tier("chat", "p", Some("priority"))
            .await
            .unwrap();
        assert_eq!(
            bind_subagent_model_settings(&store, "chat", "child", "p", None)
                .await
                .unwrap(),
            "cheap"
        );
        assert_eq!(session_profile_id(&store, "child").await, "cheap");
        assert_eq!(store.frame_reasoning_effort("child").await.unwrap(), None);
        assert_eq!(store.frame_service_tier("child").await.unwrap(), None);
        assert_eq!(
            bind_subagent_model_settings(
                &store,
                "chat",
                "child",
                "p",
                Some(wisp_core::ModelTier::Inherit)
            )
            .await
            .unwrap(),
            "strong"
        );
        assert_eq!(session_profile_id(&store, "child").await, "strong");
        assert_eq!(
            store.frame_reasoning_effort("child").await.unwrap(),
            Some("high".into())
        );
        assert_eq!(
            store.frame_service_tier("child").await.unwrap(),
            Some("priority".into())
        );
        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn clearing_last_codex_sign_in_removes_tokens_but_leaves_other_providers() {
        let profiles: Vec<_> = [
            ("default", "openai_codex"),
            ("legacy", "openai-codex"),
            ("alias", "codex"),
            ("official", "openai_chatgpt"),
            ("api", "openai"),
        ]
        .into_iter()
        .map(|(id, provider)| {
            let mut profile = test_profile(id, id, "test-model");
            profile.provider = provider.into();
            profile
        })
        .collect();
        let mut removed = Vec::new();
        clear_codex_secrets(&profiles, |key| {
            removed.push(key.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            removed,
            vec![
                "codex_oauth:default",
                "model_key:default",
                "api_key",
                "codex_oauth:legacy",
                "model_key:legacy",
                "codex_oauth:alias",
                "model_key:alias",
                wisp_llm::codex_auth::SUBSCRIPTION_SECRET,
            ]
        );
        assert!(clear_codex_secrets(&profiles, |_| Err("keyring unavailable".into())).is_err());
        removed.clear();
        clear_codex_secrets(&[], |key| {
            removed.push(key.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(removed, vec![wisp_llm::codex_auth::SUBSCRIPTION_SECRET]);
    }

    #[tokio::test]
    async fn unreadable_profiles_are_backed_up_and_salvaged_not_erased() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("unreadable.sqlite"))
            .await
            .unwrap();

        // One entry with a field of the wrong type, one valid entry.
        let good = serde_json::to_value(test_profile("keep", "Keep", "keep-model")).unwrap();
        let mut bad = serde_json::to_value(test_profile("bad", "Bad", "bad-model")).unwrap();
        bad["model"] = serde_json::json!({ "not": "a string" });
        let mixed = serde_json::json!([bad, good]).to_string();
        store.set_setting(PROFILES_KEY, &mixed).await.unwrap();
        let profiles = ensure(&store).await;
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].id, "keep");
        assert_eq!(
            store
                .get_setting(PROFILES_BACKUP_KEY)
                .await
                .unwrap()
                .as_deref(),
            Some(mixed.as_str())
        );

        // Nothing parses: the legacy default is seeded, the original survives.
        store.set_setting(PROFILES_KEY, "{broken").await.unwrap();
        let seeded = ensure(&store).await;
        assert_eq!(seeded.len(), 1);
        assert_eq!(
            store
                .get_setting(PROFILES_BACKUP_KEY)
                .await
                .unwrap()
                .as_deref(),
            Some("{broken")
        );
    }

    fn test_profile(id: &str, label: &str, model: &str) -> ModelProfile {
        ModelProfile {
            id: id.into(),
            label: label.into(),
            provider: "openai".into(),
            api_url: "u".into(),
            endpoint_suffix: String::new(),
            model: model.into(),
            has_api_key: false,
            active: false,
            max_tokens: 0,
            context_window: DEFAULT_CONTEXT_WINDOW,
            reasoning_effort: String::new(),
            endpoint_efforts: Vec::new(),
            service_tier: String::new(),
            user_agent: String::new(),
            send_user_agent: true,
            send_session_id: None,
            session_header_name: String::new(),
            supports_vision: false,
            use_for_vision: false,
            use_for_expert: false,
            use_for_image_generation: false,
            image_generation_capable: false,
            image_size: String::new(),
            image_quality: String::new(),
            image_aspect_ratio: String::new(),
            image_resolution: String::new(),
            use_for_video_generation: false,
            video_duration_secs: None,
            video_aspect_ratio: None,
            video_resolution: None,
            proxy_url: None,
        }
    }

    #[test]
    fn native_fast_matches_composer_chat_transport_capabilities() {
        let mut profile = test_profile("p", "P", "gpt-5");
        for provider in [
            "openai",
            "openai_responses",
            "openai-responses",
            "responses",
            "openai_codex",
            "openai-codex",
            "codex",
        ] {
            profile.provider = provider.into();
            assert!(supports_fast_service_tier(&profile));
        }
        for provider in ["openai_compatible", "anthropic", "xai", "acp", "unknown"] {
            profile.provider = provider.into();
            assert!(!supports_fast_service_tier(&profile));
        }
        profile.provider = "openai".into();
        profile.image_generation_capable = true;
        assert!(!supports_fast_service_tier(&profile));
        profile.image_generation_capable = false;
        profile.use_for_image_generation = true;
        assert!(!supports_fast_service_tier(&profile));
        profile.use_for_image_generation = false;
        for model in [
            "grok-imagine-video",
            "grok-imagine-video-1.5",
            "grok-imagine-video-1.5-preview",
        ] {
            profile.model = model.into();
            assert!(!supports_fast_service_tier(&profile));
        }
    }

    #[tokio::test]
    async fn endpoint_route_is_shared_by_every_model_on_the_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("routes.sqlite"))
            .await
            .unwrap();
        let mut other = test_profile("other", "Other", "other-model");
        other.api_url = "https://other.test/v1".into();
        save_raw(
            &store,
            &[
                test_profile("daily", "Daily", "daily-model"),
                test_profile("pro", "Pro", "pro-model"),
                other,
            ],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "daily").await.unwrap();
        let route = |profiles: &[ModelProfile], id: &str| {
            profiles
                .iter()
                .find(|p| p.id == id || p.model == id)
                .unwrap()
                .proxy_url
                .clone()
        };

        // A chosen route applies to the whole endpoint, not to other endpoints.
        let mut daily = test_profile("daily", "Daily", "daily-model");
        daily.proxy_url = Some(" none ".into());
        let saved = save_model_profile(&store, daily, None, false)
            .await
            .unwrap();
        assert_eq!(route(&saved, "daily").as_deref(), Some("none"));
        assert_eq!(route(&saved, "pro").as_deref(), Some("none"));
        assert_eq!(route(&saved, "other"), None);

        // An omitted route keeps the endpoint's; a new model on it adopts it.
        let saved = save_model_profile(
            &store,
            test_profile("pro", "Pro 2", "pro-model"),
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(route(&saved, "pro").as_deref(), Some("none"));
        let saved = save_model_profile(&store, test_profile("", "Mini", "mini-model"), None, false)
            .await
            .unwrap();
        assert_eq!(route(&saved, "mini-model").as_deref(), Some("none"));

        // An invalid route changes nothing.
        let before = store.get_setting(PROFILES_KEY).await.unwrap();
        for value in ["https://user:secret@proxy.test", "localhost:7890"] {
            let mut bad = test_profile("daily", "Daily", "daily-model");
            bad.proxy_url = Some(value.into());
            assert!(save_model_profile(&store, bad, None, false).await.is_err());
        }
        assert_eq!(store.get_setting(PROFILES_KEY).await.unwrap(), before);

        // Choosing inherit clears the endpoint's route; a proxy URL replaces it.
        let mut pro = test_profile("pro", "Pro", "pro-model");
        pro.proxy_url = Some(String::new());
        let saved = save_model_profile(&store, pro, None, false).await.unwrap();
        assert!(saved.iter().all(|p| p.proxy_url.is_none()));
        let mut other = test_profile("other", "Other", "other-model");
        other.api_url = "https://other.test/v1".into();
        other.proxy_url = Some("socks5://localhost:1080".into());
        let saved = save_model_profile(&store, other, None, false)
            .await
            .unwrap();
        assert_eq!(
            route(&saved, "other").as_deref(),
            Some("socks5://localhost:1080")
        );
        assert_eq!(route(&saved, "daily"), None);
    }

    #[tokio::test]
    async fn expert_profiles_persist_without_replacing_the_everyday_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("experts.sqlite"))
            .await
            .unwrap();
        let everyday = test_profile("daily", "Everyday", "daily-model");
        save_raw(&store, &[everyday]).await.unwrap();
        store.set_setting(ACTIVE_KEY, "daily").await.unwrap();
        let mut expert = test_profile("", "Senior expert", "expert-model");
        expert.use_for_expert = true;
        let saved = save_model_profile(&store, expert, None, false)
            .await
            .unwrap();
        let expert_id = saved.iter().find(|p| p.use_for_expert).unwrap().id.clone();
        assert_eq!(active_profile_id(&store).await, "daily");
        assert_eq!(expert_profiles(&store).await[0].id, expert_id);
        assert_eq!(delegation_profiles(&store).await.len(), 1);
        assert_eq!(delegation_profiles(&store).await[0].id, "daily");
        // A missing default must not select the first, expensive profile.
        let mut reordered = load_raw(&store).await;
        reordered.reverse();
        save_raw(&store, &reordered).await.unwrap();
        store
            .set_setting(ACTIVE_KEY, "deleted-model")
            .await
            .unwrap();
        assert_eq!(active_profile_id(&store).await, "daily");
        // Users can still deliberately select it for a conversation.
        store.create_project("p", "Project", "").await.unwrap();
        store
            .create_frame("f", "p", "OPERON", &expert_id)
            .await
            .unwrap();
        store.set_frame_model("f", "p", &expert_id).await.unwrap();
        assert_eq!(session_profile_id(&store, "f").await, expert_id);
        let mut expert = profile_owned(&store, &expert_id).await.unwrap();
        // Editing an explicitly selected expert must preserve that selection.
        store.set_setting(ACTIVE_KEY, &expert_id).await.unwrap();
        expert.reasoning_effort = "high".into();
        save_model_profile(&store, expert.clone(), None, false)
            .await
            .unwrap();
        assert_eq!(active_profile_id(&store).await, expert_id);
        expert.use_for_expert = false;
        save_model_profile(&store, expert, None, false)
            .await
            .unwrap();
        assert!(expert_profiles(&store).await.is_empty());
        // Reserving the current default chooses the remaining everyday model.
        expert = profile_owned(&store, &expert_id).await.unwrap();
        expert.use_for_expert = true;
        save_model_profile(&store, expert, None, false)
            .await
            .unwrap();
        assert_eq!(active_profile_id(&store).await, "daily");
    }

    #[tokio::test]
    async fn expert_assignment_requires_a_chat_model_and_an_everyday_model() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("roles.sqlite"))
            .await
            .unwrap();
        let daily = test_profile("daily", "Everyday", "daily-model");
        save_raw(&store, &[daily.clone()]).await.unwrap();
        let mut reserved = daily;
        reserved.use_for_expert = true;
        assert!(save_model_profile(&store, reserved, None, false)
            .await
            .unwrap_err()
            .contains("everyday"));
        assert!(!load_raw(&store).await[0].use_for_expert);
        let mut image = test_profile("image", "Image", "gpt-image-2");
        image.use_for_expert = true;
        assert!(save_model_profile(&store, image, None, false)
            .await
            .unwrap_err()
            .contains("chat model"));
        assert!(expert_profiles(&store).await.is_empty());
    }

    #[test]
    fn old_model_profiles_do_not_opt_in_to_expensive_expert_calls() {
        let profile: ModelProfile = serde_json::from_value(serde_json::json!({
            "id":"old", "provider":"openai", "api_url":"u", "model":"m"
        }))
        .unwrap();
        assert!(!profile.use_for_expert);
    }

    #[tokio::test]
    async fn save_then_reload_keeps_vision_assignment() {
        // repro for "checkbox lost after save+reopen": full backend round-trip
        // through save_raw + VISION_KEY + decorated.
        let tmp = std::env::temp_dir().join(format!("wisp_vision_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let mut p = test_profile("m1", "claude", "claude-opus-4-8");
        p.supports_vision = true;
        save_raw(&store, &[test_profile("m0", "text", "deepseek"), p])
            .await
            .unwrap();
        store.set_setting(VISION_KEY, "m1").await.unwrap();
        let out = decorated(&store).await;
        let m1 = out.iter().find(|p| p.id == "m1").unwrap();
        assert!(m1.supports_vision, "capability lost in persistence");
        assert!(m1.use_for_vision, "vision assignment lost after reload");
        assert!(!out.iter().find(|p| p.id == "m0").unwrap().use_for_vision);
        let json = serde_json::to_value(out).unwrap();
        assert_eq!(
            json[1]["use_for_vision"], true,
            "IPC response lost vision assignment"
        );
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn reordered_moves_named_and_keeps_unlisted_at_end() {
        let ids = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let src = vec![
            test_profile("a", "a", "a"),
            test_profile("b", "b", "b"),
            test_profile("c", "c", "c"),
        ];
        // Full reversal.
        let out = reordered(src.clone(), &ids(&["c", "b", "a"]));
        assert_eq!(
            out.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["c", "b", "a"]
        );
        // Only "c" named: it leads, unlisted a/b keep their original order.
        let out = reordered(src.clone(), &ids(&["c"]));
        assert_eq!(
            out.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["c", "a", "b"]
        );
        // Unknown id in the list is ignored, real ids still reorder.
        let out = reordered(src, &ids(&["ghost", "b", "a"]));
        assert_eq!(
            out.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["b", "a", "c"]
        );
    }

    #[tokio::test]
    async fn session_profile_binding_does_not_change_other_sessions() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_session_models_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        save_raw(
            &store,
            &[
                test_profile("m1", "first", "model-1"),
                test_profile("m2", "second", "model-2"),
            ],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "m1").await.unwrap();
        store.create_frame("a", "p", "OPERON", "m1").await.unwrap();
        store.create_frame("b", "p", "OPERON", "m1").await.unwrap();

        store.set_frame_model("a", "p", "m2").await.unwrap();

        assert_eq!(session_profile_id(&store, "a").await, "m2");
        assert_eq!(session_profile_id(&store, "b").await, "m1");
        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn derived_session_inherits_source_model_not_global_default() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_session_model_copy_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        save_raw(
            &store,
            &[
                test_profile("m1", "first", "model-1"),
                test_profile("m2", "second", "model-2"),
            ],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "m1").await.unwrap();
        store
            .create_frame("parent", "p", "OPERON", "m1")
            .await
            .unwrap();
        store
            .create_frame("child", "p", "OPERON", "m1")
            .await
            .unwrap();
        store.set_frame_model("parent", "p", "m2").await.unwrap();
        store
            .set_frame_reasoning_effort("parent", "p", Some("high"))
            .await
            .unwrap();
        store
            .set_frame_service_tier("parent", "p", Some("priority"))
            .await
            .unwrap();

        copy_session_model_settings(&store, "parent", "child", "p")
            .await
            .unwrap();
        assert_eq!(session_profile_id(&store, "child").await, "m2");
        assert_eq!(
            store.frame_reasoning_effort("child").await.unwrap(),
            Some("high".into())
        );
        assert_eq!(
            store.frame_service_tier("child").await.unwrap(),
            Some("priority".into())
        );

        // The per-conversation subagent override travels with a branch too.
        store
            .set_frame_subagent_model("parent", "p", Some("m1"))
            .await
            .unwrap();
        copy_session_model_settings(&store, "parent", "child", "p")
            .await
            .unwrap();
        assert_eq!(
            store.frame_subagent_model("child").await.unwrap(),
            Some("m1".into())
        );
        store
            .set_frame_subagent_model("parent", "p", None)
            .await
            .unwrap();

        // A later copy follows the source's switch, including cleared overrides.
        store.set_frame_model("parent", "p", "m1").await.unwrap();
        store
            .set_frame_reasoning_effort("parent", "p", None)
            .await
            .unwrap();
        store
            .set_frame_service_tier("parent", "p", None)
            .await
            .unwrap();
        copy_session_model_settings(&store, "parent", "child", "p")
            .await
            .unwrap();
        assert_eq!(session_profile_id(&store, "child").await, "m1");
        assert_eq!(store.frame_reasoning_effort("child").await.unwrap(), None);
        assert_eq!(store.frame_service_tier("child").await.unwrap(), None);
        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn dangling_session_model_rebinds_to_active_chat_profile() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_session_model_rebind_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        save_raw(
            &store,
            &[
                test_profile("m1", "first", "model-1"),
                test_profile("m2", "second", "model-2"),
            ],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "m2").await.unwrap();
        store
            .create_frame("lmstudio", "p", "OPERON", "m3")
            .await
            .unwrap();
        store.create_frame("ok", "p", "OPERON", "m1").await.unwrap();

        let (id, rebound) = resolve_session_profile(&store, "lmstudio").await;
        assert_eq!(id, "m2");
        assert!(rebound);
        assert_eq!(
            store.frame_model("lmstudio").await.unwrap().as_deref(),
            Some("m2")
        );
        assert_eq!(session_profile_id(&store, "ok").await, "m1");
        assert_eq!(
            store.frame_model("ok").await.unwrap().as_deref(),
            Some("m1")
        );
        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn session_reasoning_override_does_not_change_profile_or_sibling() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_session_reasoning_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        let mut profile = test_profile("m1", "reasoner", "model-1");
        profile.reasoning_effort = "max".into();
        save_raw(&store, &[profile]).await.unwrap();
        store.set_setting(ACTIVE_KEY, "m1").await.unwrap();
        store.create_frame("a", "p", "OPERON", "m1").await.unwrap();
        store.create_frame("b", "p", "OPERON", "m1").await.unwrap();

        store
            .set_frame_reasoning_effort("a", "p", Some("high"))
            .await
            .unwrap();

        assert_eq!(session_reasoning_effort(&store, "a", "max").await, "high");
        assert_eq!(session_reasoning_effort(&store, "b", "max").await, "max");
        assert_eq!(profile_llm(&store, "m1").await.unwrap().5, "max");
        assert_eq!(profile_llm(&store, "m1").await.unwrap().6, "");
        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn cleared_or_empty_session_override_inherits_profile() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_session_reasoning_clear_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        store.create_frame("a", "p", "OPERON", "m1").await.unwrap();
        store.create_frame("b", "p", "OPERON", "m1").await.unwrap();

        store
            .set_frame_reasoning_effort("a", "p", Some("high"))
            .await
            .unwrap();
        assert_eq!(session_reasoning_effort(&store, "a", "max").await, "high");
        // Clearing the override (selecting "default" in the composer) makes
        // the session follow the profile default again.
        store
            .set_frame_reasoning_effort("a", "p", None)
            .await
            .unwrap();
        assert_eq!(session_reasoning_effort(&store, "a", "max").await, "max");
        // Legacy rows hold Some("") for "provider default"; they must not pin
        // the session away from the profile either.
        store
            .set_frame_reasoning_effort("b", "p", Some(""))
            .await
            .unwrap();
        assert_eq!(session_reasoning_effort(&store, "b", "max").await, "max");
        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn session_service_tier_is_tristate_and_session_scoped() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_session_service_tier_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        store.create_frame("a", "p", "OPERON", "m1").await.unwrap();
        store.create_frame("b", "p", "OPERON", "m1").await.unwrap();

        assert_eq!(
            session_service_tier(&store, "a", "priority").await,
            "priority"
        );
        assert_eq!(session_service_tier(&store, "b", "").await, "");
        store
            .set_frame_service_tier("a", "p", Some(""))
            .await
            .unwrap();
        assert_eq!(session_service_tier(&store, "a", "priority").await, "");
        assert_eq!(
            session_service_tier(&store, "b", "priority").await,
            "priority"
        );
        store
            .set_frame_service_tier("a", "p", Some("fast"))
            .await
            .unwrap();
        assert_eq!(session_service_tier(&store, "a", "").await, "priority");
        store.set_frame_service_tier("a", "p", None).await.unwrap();
        assert_eq!(
            session_service_tier(&store, "a", "priority").await,
            "priority"
        );

        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn vision_capability_follows_the_input_profile() {
        let tmp =
            std::env::temp_dir().join(format!("wisp_input_vision_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let text = test_profile("m0", "text", "text-model");
        let mut vision = test_profile("m1", "vision", "vision-model");
        vision.supports_vision = true;
        save_raw(&store, &[text, vision]).await.unwrap();
        store.set_setting(ACTIVE_KEY, "m0").await.unwrap();

        assert!(!supports_vision(&store, None).await);
        assert!(supports_vision(&store, Some("m1")).await);
        assert!(!supports_vision(&store, Some("missing")).await);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn use_for_vision_survives_deserialization() {
        // Repro for the "checkbox lost after save" report: the incoming
        // command payload must keep both role assignments.
        let p: ModelProfile = serde_json::from_str(
            r#"{"id":"m1","label":"l","provider":"anthropic","api_url":"u","model":"m",
                "max_tokens":8192,"reasoning_effort":"medium",
                "supports_vision":true,"use_for_vision":true,
                "use_for_image_generation":true}"#,
        )
        .unwrap();
        assert!(p.supports_vision);
        assert!(p.use_for_vision, "use_for_vision dropped on deserialize");
        assert!(
            p.use_for_image_generation,
            "use_for_image_generation dropped on deserialize"
        );
        assert_eq!(p.context_window, DEFAULT_CONTEXT_WINDOW);
        assert!(p.user_agent.is_empty());
        assert!(p.send_user_agent);
        assert_eq!(p.send_session_id, None);
        assert!(p.session_header_name.is_empty());
        assert!(
            p.service_tier.is_empty(),
            "missing service_tier should default empty"
        );
    }

    #[tokio::test]
    async fn user_agent_persists_and_follows_the_selected_profile() {
        let path =
            std::env::temp_dir().join(format!("wisp_user_agent_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&path).await.unwrap();
        let mut custom = test_profile("custom", "custom", "model-1");
        custom.user_agent = "research-client/1.0".into();
        custom.send_user_agent = false;
        custom.send_session_id = Some(true);
        custom.session_header_name = "x-custom-session".into();
        custom.supports_vision = true;
        save_raw(
            &store,
            &[custom, test_profile("default", "default", "model-2")],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "custom").await.unwrap();
        store.set_setting(VISION_KEY, "custom").await.unwrap();
        let advanced = active_llm_advanced(&store).await;
        assert!(!advanced.4);
        assert_eq!(advanced.5, Some(true));
        assert_eq!(advanced.6, "x-custom-session");
        for config in [
            profile_llm(&store, "custom").await.unwrap(),
            vision_config(&store).await.unwrap(),
        ] {
            assert!(!config.8);
            assert_eq!(config.9, Some(true));
            assert_eq!(config.10, "x-custom-session");
        }
        let defaults = profile_llm(&store, "default").await.unwrap();
        assert!(defaults.8);
        assert_eq!(defaults.9, None);
        assert!(defaults.10.is_empty());
        assert_eq!(active_llm_advanced(&store).await.3, "research-client/1.0");
        assert_eq!(
            profile_llm(&store, "custom").await.unwrap().7,
            "research-client/1.0"
        );
        assert_eq!(
            vision_config(&store).await.unwrap().7,
            "research-client/1.0"
        );
        assert_eq!(profile_llm(&store, "default").await.unwrap().7, "");
        let mut profiles = ensure(&store).await;
        profiles
            .iter_mut()
            .find(|p| p.id == "custom")
            .unwrap()
            .user_agent
            .clear();
        save_raw(&store, &profiles).await.unwrap();
        assert_eq!(active_llm_advanced(&store).await.3, "");
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn service_tier_roundtrips_on_model_profile() {
        let mut profile = test_profile("m1", "codex", "gpt-5.6-sol");
        profile.provider = "openai_responses".into();
        profile.service_tier = "priority".into();
        profile.reasoning_effort = "high".into();
        let json = serde_json::to_string(&profile).unwrap();
        let restored: ModelProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.service_tier, "priority");
        assert_eq!(restored.reasoning_effort, "high");
    }

    #[test]
    fn older_profiles_without_label_still_load() {
        let profiles: Vec<ModelProfile> = serde_json::from_str(
            r#"[{"id":"m1","provider":"openai","api_url":"https://api.deepseek.com","model":"deepseek-v4-flash"}]"#,
        )
        .unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].id, "m1");
        assert!(profiles[0].label.is_empty());
    }

    #[test]
    fn context_window_survives_profile_roundtrip() {
        let mut profile = test_profile("m1", "reader", "cheap-reader");
        profile.context_window = 32_768;
        let json = serde_json::to_string(&profile).unwrap();
        let restored: ModelProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.context_window, 32_768);
    }

    fn kimi_coding_profile(model: &str) -> ModelProfile {
        let mut profile = test_profile("m1", "kimi", model);
        profile.api_url = "https://api.kimi.com/coding/v1".into();
        profile
    }

    #[test]
    fn clamp_to_catalog_caps_over_declared_limits() {
        let mut profile = kimi_coding_profile("k3-256k");
        profile.context_window = 1_000_000;
        profile.max_tokens = 999_999;
        clamp_to_catalog(&mut profile);
        assert_eq!(profile.context_window, 262_144);
        assert_eq!(profile.max_tokens, 262_144);
    }

    #[test]
    fn clamp_to_catalog_keeps_unset_and_unknown_values() {
        // max_tokens = 0 means "unset" and stays.
        let mut profile = kimi_coding_profile("k3-256k");
        profile.max_tokens = 0;
        clamp_to_catalog(&mut profile);
        assert_eq!(profile.max_tokens, 0);
        // Unknown models are left alone.
        let mut unknown = test_profile("m2", "x", "totally-unknown");
        unknown.context_window = 500_000;
        unknown.max_tokens = 90_000;
        clamp_to_catalog(&mut unknown);
        assert_eq!(unknown.context_window, 500_000);
        assert_eq!(unknown.max_tokens, 90_000);
    }

    #[test]
    fn subscription_profiles_take_the_provider_window_not_the_stored_default() {
        let mut codex = test_profile("c", "Codex", "gpt-6-astra");
        codex.provider = "openai_codex".into();
        codex.api_url = wisp_llm::codex_auth::DEFAULT_BASE_URL.into();
        codex.context_window = DEFAULT_CONTEXT_WINDOW;
        let codex = with_subscription_window(codex);
        assert_eq!(codex.context_window, 272_000);
        assert_eq!(effective_context_window(&codex), 272_000);
        // Sign in with ChatGPT rides the public API: catalog window applies.
        let mut chatgpt = test_profile("g", "ChatGPT", "gpt-6-astra");
        chatgpt.provider = "openai_chatgpt".into();
        chatgpt.api_url = "https://api.openai.com/v1".into();
        assert_eq!(with_subscription_window(chatgpt).context_window, 1_050_000);
        // API-key profiles keep what the user typed.
        let mut api = test_profile("a", "API", "gpt-6-astra");
        api.context_window = 200_000;
        assert_eq!(with_subscription_window(api).context_window, 200_000);
    }

    #[test]
    fn effective_context_window_respects_catalog_ceiling() {
        let mut over = kimi_coding_profile("k3-256k");
        over.context_window = 1_000_000;
        assert_eq!(effective_context_window(&over), 262_144);
        // Unknown models keep their declared value.
        let mut unknown = test_profile("m2", "x", "totally-unknown");
        unknown.context_window = 500_000;
        assert_eq!(effective_context_window(&unknown), 500_000);
        // Degenerate values still fall back to the default window.
        unknown.context_window = 100;
        assert_eq!(effective_context_window(&unknown), DEFAULT_CONTEXT_WINDOW);
    }

    #[test]
    fn fresh_id_is_random_and_ignores_legacy_counters() {
        let existing = vec![test_profile("m1", "a", "x"), test_profile("m2", "b", "y")];
        let id = fresh_id(&existing);
        let suffix = id.strip_prefix("m-").unwrap();
        assert_eq!(suffix.len(), 12, "{id}");
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        assert_ne!(fresh_id(&existing), id);
    }

    #[tokio::test]
    async fn deleted_profile_id_is_not_reissued_to_the_next_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("reuse.sqlite"))
            .await
            .unwrap();
        save_raw(&store, &[test_profile("daily", "Everyday", "daily-model")])
            .await
            .unwrap();
        store.set_setting(ACTIVE_KEY, "daily").await.unwrap();
        let saved = save_model_profile(&store, test_profile("", "Old", "old-model"), None, false)
            .await
            .unwrap();
        let old_id = saved
            .iter()
            .find(|p| p.model == "old-model")
            .unwrap()
            .id
            .clone();
        // The persistence step of remove_model.
        let remaining: Vec<_> = saved.into_iter().filter(|p| p.id != old_id).collect();
        save_raw(&store, &remaining).await.unwrap();

        let saved = save_model_profile(&store, test_profile("", "New", "new-model"), None, false)
            .await
            .unwrap();
        let new_id = saved
            .iter()
            .find(|p| p.model == "new-model")
            .unwrap()
            .id
            .clone();
        assert_ne!(new_id, old_id);
        // A Specialist or session still naming the deleted id resolves to
        // nothing instead of adopting the unrelated new profile.
        assert!(profile_owned(&store, &old_id).await.is_none());
    }

    #[tokio::test]
    async fn adding_api_access_keeps_a_usable_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("default.sqlite"))
            .await
            .unwrap();
        save_raw(&store, &[test_profile("daily", "Everyday", "daily-model")])
            .await
            .unwrap();
        store.set_setting(ACTIVE_KEY, "daily").await.unwrap();
        // The add form saves each new model in turn, as "Add API access" does.
        for model in ["deepseek-v4-flash", "deepseek-v4-pro"] {
            let mut added = test_profile("", "", model);
            added.api_url = "http://127.0.0.1:9/v1".into();
            save_model_profile(&store, added, None, false)
                .await
                .unwrap();
        }
        assert_eq!(active_profile_id(&store).await, "daily");
        // A stale active id still resolves to the usable everyday model.
        store.set_setting(ACTIVE_KEY, "deleted").await.unwrap();
        save_model_profile(&store, test_profile("", "", "third"), None, false)
            .await
            .unwrap();
        assert_eq!(active_profile_id(&store).await, "daily");
    }

    #[tokio::test]
    async fn first_real_model_replaces_the_unconfigured_placeholder_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("fresh.sqlite"))
            .await
            .unwrap();
        let placeholder = ensure(&store).await;
        assert_eq!(placeholder.len(), 1);
        assert_eq!(placeholder[0].id, "default");
        assert!(placeholder[0].label.is_empty());
        assert_eq!(active_profile_id(&store).await, "default");
        let saved = save_model_profile(&store, test_profile("", "", "first"), None, false)
            .await
            .unwrap();
        let first = saved
            .iter()
            .find(|p| p.model == "first")
            .unwrap()
            .id
            .clone();
        assert_eq!(active_profile_id(&store).await, first);
        // The next one leaves the now usable default alone.
        save_model_profile(&store, test_profile("", "", "second"), None, false)
            .await
            .unwrap();
        assert_eq!(active_profile_id(&store).await, first);
    }

    #[tokio::test]
    async fn untouched_placeholder_name_reads_as_the_model_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("label.sqlite"))
            .await
            .unwrap();
        // Older installs stored the placeholder as "Default" and kept it
        // after the user filled in the model.
        let mut legacy = test_profile("default", "Default", "deepseek/deepseek-flash");
        legacy.api_url = "http://127.0.0.1:3425/v1".into();
        let renamed = test_profile("other", "Default", "gpt-5.5");
        save_raw(&store, &[legacy, renamed]).await.unwrap();
        store.set_setting(ACTIVE_KEY, "default").await.unwrap();
        assert_eq!(active_label(&store).await, "deepseek/deepseek-flash");
        let profiles = ensure(&store).await;
        // Only the placeholder id is rewritten; a user may name a model "Default".
        assert_eq!(profiles[1].label, "Default");
        let unconfigured = without_placeholder_label(test_profile("default", "Default", ""));
        assert!(unconfigured.label.is_empty());
    }

    #[test]
    fn endpoint_suffix_rejects_text_that_is_not_a_url_path() {
        assert_eq!(
            normalize_endpoint_suffix("anthropic").unwrap(),
            "/anthropic"
        );
        assert_eq!(
            normalize_endpoint_suffix("/v1/images/generations/").unwrap(),
            "/v1/images/generations"
        );
        for bad in ["坏网关", "/my gateway", "a//b", "/v1%2F"] {
            assert!(normalize_endpoint_suffix(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_keyless_local_gateway_counts_as_set_up() {
        let local = "http://127.0.0.1:3425/v1";
        assert!(model_access_ready(
            "openai",
            local,
            "deepseek/deepseek-flash",
            ""
        ));
        assert!(model_access_ready(
            "anthropic",
            "http://localhost:8080",
            "m",
            ""
        ));
        // A key always counts, wherever the API lives.
        assert!(model_access_ready(
            "openai",
            "https://api.deepseek.com",
            "m",
            "sk-x"
        ));
        // No key on a remote API, no model yet, or a sign-in provider: not ready.
        assert!(!model_access_ready(
            "openai",
            "https://api.deepseek.com",
            "m",
            ""
        ));
        assert!(!model_access_ready("openai", local, "  ", ""));
        assert!(!model_access_ready("openai_chatgpt", local, "m", ""));
    }

    #[test]
    fn loopback_api_urls_are_recognized_exactly() {
        for url in [
            "http://127.0.0.1:3425/v1",
            "http://127.1.2.3",
            "http://localhost:11434/v1",
            "http://LOCALHOST",
            "http://gateway.localhost/v1",
            "http://[::1]:8080/v1",
        ] {
            assert!(is_loopback_api_url(url), "{url}");
        }
        for url in [
            "https://api.deepseek.com",
            "http://localhost.example.com",
            "http://10.0.0.2:3425/v1",
            "127.0.0.1:3425",
            "",
        ] {
            assert!(!is_loopback_api_url(url), "{url}");
        }
    }

    #[test]
    fn endpoint_efforts_are_sanitized_identifiers() {
        let raw: Vec<String> = ["none", "low", "low", "High", "x-high", "", "max"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(sanitized_efforts(&raw), ["none", "low", "x-high", "max"]);
    }

    #[test]
    fn vision_assignment_marker_is_serialized_for_ui() {
        let mut profile = test_profile("m1", "vision", "v");
        profile.supports_vision = true;
        profile.use_for_vision = true;
        let json = serde_json::to_string(&profile).unwrap();
        assert!(json.contains("supports_vision"));
        assert!(json.contains("\"use_for_vision\":true"));
    }

    #[test]
    fn vision_capability_uses_marker() {
        let mut profile = test_profile("m1", "vision", "v");
        profile.supports_vision = true;
        assert!(can_describe_images(&profile));
        profile.supports_vision = false;
        assert!(!can_describe_images(&profile));
        profile.supports_vision = true;
        profile.model = "gpt-image-2".into();
        assert!(!can_describe_images(&profile));
    }

    #[test]
    fn image_generation_accepts_openai_and_xai_models() {
        let mut profile = test_profile("image", "image", "gpt-image-2");
        profile.provider = "openai_responses".into();
        assert!(can_generate_images(&profile));

        profile.model = "grok-imagine-image-2.0".into();
        profile.provider = "openai".into();
        assert!(can_generate_images(&profile));
        profile.model = "xai/grok-imagine-image-2.0".into();
        assert!(can_generate_images(&profile));

        profile.provider = "anthropic".into();
        assert!(!can_generate_images(&profile));
        profile.provider = "openai".into();
        profile.model = "gpt-image-1".into();
        assert!(!can_generate_images(&profile));
        profile.model = "grok-imagine-image".into();
        assert!(!can_generate_images(&profile));
        profile.use_for_image_generation = true;
        for model in ["gpt-image-2.5", "vendor/custom-raster-v3", "dall-e-3"] {
            profile.model = model.into();
            assert!(can_generate_images(&profile), "{model}");
            assert!(!is_chat_model(&profile));
        }
        profile.provider = "anthropic".into();
        assert!(!can_generate_images(&profile));
        assert!(!supports_image_generation("openai", "  "));
        assert!(!is_chat_model(&test_profile(
            "image",
            "image",
            "grok-imagine-image-2.0"
        )));
    }

    #[test]
    fn image_generation_options_are_normalized_per_family() {
        let mut grok = test_profile("image", "image", "grok-imagine-image-2.0");
        grok.image_aspect_ratio = "16:9".into();
        grok.image_resolution = "2k".into();
        grok.image_quality = "low".into();
        grok.image_size = "1024x1024".into();
        normalize_image_options(&mut grok).unwrap();
        assert!(grok.image_size.is_empty());
        assert_eq!(grok.image_aspect_ratio, "16:9");
        assert_eq!(grok.image_resolution, "2k");

        grok.image_aspect_ratio = "square".into();
        assert!(normalize_image_options(&mut grok).is_err());

        let mut openai = test_profile("image", "image", "gpt-image-2");
        openai.image_size = "1536x1024".into();
        openai.image_quality = "high".into();
        openai.image_aspect_ratio = "16:9".into();
        normalize_image_options(&mut openai).unwrap();
        assert_eq!(openai.image_size, "1536x1024");
        assert!(openai.image_aspect_ratio.is_empty());

        let mut gemini = test_profile("gemini-img", "gemini-img", "gemini-2.5-flash-image");
        gemini.provider = "gemini".into();
        gemini.image_aspect_ratio = "16:9".into();
        gemini.image_resolution = "2k".into();
        gemini.image_size = "1024x1024".into();
        gemini.image_quality = "high".into();
        normalize_image_options(&mut gemini).unwrap();
        assert!(gemini.image_size.is_empty());
        assert!(gemini.image_quality.is_empty());
        assert_eq!(gemini.image_aspect_ratio, "16:9");
        assert_eq!(gemini.image_resolution, "2K");
        assert!(can_generate_images(&gemini));
        assert!(!is_chat_model(&gemini));
        assert!(normalize_image_role(&mut gemini, None, true).is_err());

        gemini.image_resolution = "8k".into();
        assert!(normalize_image_options(&mut gemini).is_err());
        gemini.image_resolution = "auto".into();
        gemini.image_aspect_ratio = "wide".into();
        assert!(normalize_image_options(&mut gemini).is_err());

        let mut gemini_custom = test_profile("gemini-custom", "gemini-custom", "gemini-4-image");
        gemini_custom.provider = "gemini".into();
        assert!(can_generate_images(&gemini_custom));
        assert!(!is_chat_model(&gemini_custom));
        let mut gemini_openai = test_profile(
            "gemini-or",
            "gemini-or",
            "google/gemini-3.1-flash-image-preview",
        );
        gemini_openai.provider = "openai".into();
        assert!(can_generate_images(&gemini_openai));
        assert!(!is_chat_model(&gemini_openai));
    }

    #[tokio::test]
    async fn image_generation_requires_an_explicit_assignment() {
        let tmp =
            std::env::temp_dir().join(format!("wisp_image_gen_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let chat = test_profile("chat", "chat", "gpt-5.5");
        let mut image = test_profile("image", "image", "gpt-image-2");
        image.provider = "openai_responses".into();
        save_raw(&store, &[chat, image]).await.unwrap();

        assert!(image_generation_config(&store).await.is_none());
        store
            .set_setting(IMAGE_GENERATION_KEY, "image")
            .await
            .unwrap();
        let (url, model, _key, options) = image_generation_config(&store).await.unwrap();
        assert_eq!(
            options,
            ImageGenerationOptions {
                provider: "openai_responses".into(),
                ..Default::default()
            }
        );
        assert_eq!(url, "u");
        assert_eq!(model, "gpt-image-2");

        let decorated = decorated(&store).await;
        assert!(
            decorated
                .iter()
                .find(|profile| profile.id == "image")
                .unwrap()
                .use_for_image_generation
        );
        assert_eq!(
            delegation_profiles(&store)
                .await
                .iter()
                .map(|profile| profile.id.as_str())
                .collect::<Vec<_>>(),
            ["chat"]
        );
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn custom_image_role_survives_deselection_reload_and_retains_options() {
        let tmp =
            std::env::temp_dir().join(format!("wisp_custom_image_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let chat = test_profile("chat", "chat", "gpt-5.5");
        let mut image = test_profile("image", "image", "gpt-image-2.5");
        image.use_for_image_generation = true;
        image.image_size = "1536x1024".into();
        image.image_quality = "high".into();
        normalize_image_role(&mut image, None, false).unwrap();
        normalize_image_options(&mut image).unwrap();
        assert!(image.image_generation_capable);
        save_raw(&store, &[chat.clone(), image.clone()])
            .await
            .unwrap();
        store
            .set_setting(IMAGE_GENERATION_KEY, "image")
            .await
            .unwrap();
        let (_, model, _, options) = image_generation_config(&store).await.unwrap();
        assert_eq!(model, "gpt-image-2.5");
        assert_eq!(options.size, "1536x1024");
        assert_eq!(options.quality, "high");
        store.set_setting(IMAGE_GENERATION_KEY, "").await.unwrap();
        let mut deselected = decorated(&store)
            .await
            .into_iter()
            .find(|p| p.id == "image")
            .unwrap();
        assert!(!deselected.use_for_image_generation);
        assert!(deselected.image_generation_capable);
        assert!(!is_chat_model(&deselected));
        normalize_image_role(&mut deselected, Some(&image), false).unwrap();
        save_raw(&store, &[chat, deselected.clone()]).await.unwrap();
        assert_eq!(
            delegation_profiles(&store)
                .await
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["chat"]
        );
        assert!(image_generation_config(&store).await.is_none());
        deselected.model = "renamed-chat-id".into();
        normalize_image_role(&mut deselected, Some(&image), false).unwrap();
        assert!(!deselected.image_generation_capable);
        assert!(is_chat_model(&deselected));
        drop(store);
        let _ = std::fs::remove_file(tmp);
    }

    #[tokio::test]
    async fn explicit_chat_recovery_keeps_identity_credentials_and_restores_vision() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("models.sqlite"))
            .await
            .unwrap();
        let id = format!("recover-{}", uuid::Uuid::new_v4());
        let mut profile = test_profile(&id, "original", "gateway/custom-chat-id");
        profile.supports_vision = true;
        profile.use_for_vision = true;
        let fallback = test_profile("fallback", "fallback", "other-chat-id");
        // Use the in-memory secret cache: this test never writes real credentials.
        secret_cache()
            .lock()
            .unwrap()
            .insert(secret_name(&id), "test-key".into());
        save_raw(&store, &[profile.clone(), fallback])
            .await
            .unwrap();
        store.set_setting(ACTIVE_KEY, &id).await.unwrap();
        store.set_setting(VISION_KEY, &id).await.unwrap();
        store.create_project("p", "project", "").await.unwrap();
        store
            .create_frame("session", "p", "OPERON", &id)
            .await
            .unwrap();

        profile.use_for_vision = false;
        profile.supports_vision = false;
        profile.use_for_image_generation = true;
        profile.image_size = "1536x1024".into();
        let saved = save_model_profile(&store, profile, None, false)
            .await
            .unwrap();
        let mut image = saved.into_iter().find(|p| p.id == id).unwrap();
        assert!(image.image_generation_capable);
        assert_eq!(active_profile_id(&store).await, "fallback");
        assert_eq!(session_profile_id(&store, "session").await, "fallback");

        // Assignment-only deselection, including an old client with a false
        // capability field, must retain the custom image-only role.
        image.use_for_image_generation = false;
        image.image_generation_capable = false;
        let saved = save_model_profile(&store, image, None, false)
            .await
            .unwrap();
        let mut restored = saved.into_iter().find(|p| p.id == id).unwrap();
        assert!(restored.image_generation_capable);
        assert!(!is_chat_model(&restored));
        assert!(image_generation_config(&store).await.is_none());

        // Explicit recovery runs before vision eligibility validation.
        restored.supports_vision = true;
        restored.use_for_vision = true;
        let saved = save_model_profile(&store, restored, None, true)
            .await
            .unwrap();
        let restored = saved.iter().find(|p| p.id == id).unwrap();
        assert_eq!(restored.model, "gateway/custom-chat-id");
        assert_eq!(restored.label, "original");
        assert!(!restored.image_generation_capable);
        assert!(restored.use_for_vision);
        assert!(restored.has_api_key);
        assert_eq!(key_for(&id), "test-key");
        assert!(restored.image_size.is_empty());
        assert!(delegation_profiles(&store).await.iter().any(|p| p.id == id));
        assert_eq!(active_profile_id(&store).await, "fallback");
        assert_eq!(session_profile_id(&store, "session").await, "fallback");
        store.set_setting(ACTIVE_KEY, &id).await.unwrap();
        assert_eq!(active_profile_id(&store).await, id);
        let reloaded = decorated(&store).await;
        assert!(reloaded
            .iter()
            .any(|p| p.id == id && p.active && p.use_for_vision));
        secret_cache().lock().unwrap().remove(&secret_name(&id));
    }

    #[tokio::test]
    async fn failed_chat_recovery_does_not_change_saved_role_or_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&dir.path().join("models.sqlite"))
            .await
            .unwrap();
        let mut image = test_profile("image", "image", "custom-image-id");
        image.image_generation_capable = true;
        image.use_for_image_generation = true;
        save_raw(
            &store,
            &[test_profile("chat", "chat", "chat-id"), image.clone()],
        )
        .await
        .unwrap();
        store.set_setting(ACTIVE_KEY, "chat").await.unwrap();
        store
            .set_setting(IMAGE_GENERATION_KEY, "image")
            .await
            .unwrap();
        let before = store.get_setting(PROFILES_KEY).await.unwrap();
        image.use_for_image_generation = false;
        image.use_for_vision = true;
        image.supports_vision = false;
        assert!(save_model_profile(&store, image, None, true).await.is_err());
        assert_eq!(store.get_setting(PROFILES_KEY).await.unwrap(), before);
        assert_eq!(
            store
                .get_setting(IMAGE_GENERATION_KEY)
                .await
                .unwrap()
                .as_deref(),
            Some("image")
        );
        assert_eq!(active_profile_id(&store).await, "chat");
    }

    #[test]
    fn chat_recovery_rejects_generation_assignment_and_known_dedicated_models() {
        for model in [
            "gpt-image-2",
            "vendor/grok-imagine-image-2.0",
            "grok-imagine-video",
        ] {
            let mut profile = test_profile("image", "image", model);
            assert!(normalize_image_role(&mut profile, None, true).is_err());
        }
        let mut profile = test_profile("image", "image", "custom-id");
        profile.use_for_image_generation = true;
        assert!(normalize_image_role(&mut profile, None, true).is_err());
    }

    #[test]
    fn video_generation_matches_exact_model_ids() {
        for model in [
            "grok-imagine-video",
            "Grok-Imagine-Video",
            "grok-imagine-video-1.5",
            "grok-imagine-video-1.5-preview",
            "xai/grok-imagine-video-1.5-preview",
        ] {
            assert!(is_video_generation_model(model), "{model}");
        }
        // Exact ids only: the base id must not absorb longer siblings, and
        // unrelated models (chat, image) must not match.
        for model in [
            "grok-imagine-video-2.0",
            "grok-imagine-video-1.5-preview-2",
            "grok-imagine-image-2.0",
            "gpt-image-2",
            "gpt-5.5",
        ] {
            assert!(!is_video_generation_model(model), "{model}");
        }
        assert!(!is_chat_model(&test_profile(
            "video",
            "video",
            "grok-imagine-video-1.5-preview"
        )));
    }

    #[test]
    fn video_generation_requires_a_compatible_provider() {
        let mut profile = test_profile("video", "video", "grok-imagine-video");
        assert!(can_generate_videos(&profile));
        profile.provider = "openai_compatible".into();
        assert!(can_generate_videos(&profile));
        profile.provider = "anthropic".into();
        assert!(!can_generate_videos(&profile));
        profile.provider = "openai".into();
        profile.model = "grok-imagine-video-2.0".into();
        assert!(!can_generate_videos(&profile));
    }

    #[test]
    fn video_options_are_normalized() {
        let mut video = test_profile("video", "video", "grok-imagine-video");
        video.video_duration_secs = Some(42);
        video.video_aspect_ratio = Some(" 9:16 ".into());
        video.video_resolution = Some("4k".into());
        normalize_video_options(&mut video);
        assert_eq!(video.video_duration_secs, Some(15));
        assert_eq!(video.video_aspect_ratio.as_deref(), Some("9:16"));
        assert_eq!(video.video_resolution, None);

        video.video_duration_secs = Some(0);
        normalize_video_options(&mut video);
        assert_eq!(video.video_duration_secs, Some(1));

        // Non-video profiles drop any leftover video options.
        let mut chat = test_profile("chat", "chat", "gpt-5.5");
        chat.video_duration_secs = Some(5);
        chat.video_aspect_ratio = Some("16:9".into());
        normalize_video_options(&mut chat);
        assert_eq!(chat.video_duration_secs, None);
        assert_eq!(chat.video_aspect_ratio, None);
    }

    #[tokio::test]
    async fn video_generation_requires_an_explicit_assignment() {
        let tmp =
            std::env::temp_dir().join(format!("wisp_video_gen_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let chat = test_profile("chat", "chat", "gpt-5.5");
        let mut video = test_profile("video", "video", "grok-imagine-video-1.5");
        video.video_duration_secs = Some(10);
        video.video_aspect_ratio = Some("9:16".into());
        save_raw(&store, &[chat, video]).await.unwrap();

        assert!(video_generation_config(&store).await.is_none());
        store
            .set_setting(VIDEO_GENERATION_KEY, "video")
            .await
            .unwrap();
        let (url, model, _key, options) = video_generation_config(&store).await.unwrap();
        assert_eq!(url, "u");
        assert_eq!(model, "grok-imagine-video-1.5");
        assert_eq!(options.duration_secs, 10);
        assert_eq!(options.aspect_ratio, "9:16");
        assert_eq!(options.resolution, "720p");

        let decorated = decorated(&store).await;
        assert!(
            decorated
                .iter()
                .find(|profile| profile.id == "video")
                .unwrap()
                .use_for_video_generation
        );
        assert_eq!(
            delegation_profiles(&store)
                .await
                .iter()
                .map(|profile| profile.id.as_str())
                .collect::<Vec<_>>(),
            ["chat"]
        );
        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn video_generation_config_falls_back_to_option_defaults() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_video_gen_defaults_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        save_raw(
            &store,
            &[
                test_profile("chat", "chat", "gpt-5.5"),
                test_profile("video", "video", "grok-imagine-video"),
            ],
        )
        .await
        .unwrap();
        store
            .set_setting(VIDEO_GENERATION_KEY, "video")
            .await
            .unwrap();

        let (_url, _model, _key, options) = video_generation_config(&store).await.unwrap();
        assert_eq!(options, VideoGenerationOptions::default());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn use_for_video_generation_survives_deserialization() {
        let p: ModelProfile = serde_json::from_str(
            r#"{"id":"m1","label":"l","provider":"openai","api_url":"u","model":"grok-imagine-video",
                "use_for_video_generation":true,"video_duration_secs":8,
                "video_aspect_ratio":"9:16","video_resolution":"1080p"}"#,
        )
        .unwrap();
        assert!(p.use_for_video_generation);
        assert_eq!(p.video_duration_secs, Some(8));
        assert_eq!(p.video_aspect_ratio.as_deref(), Some("9:16"));
        assert_eq!(p.video_resolution.as_deref(), Some("1080p"));
    }

    #[tokio::test]
    async fn image_generation_profile_is_never_the_active_chat_model() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_image_gen_active_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let chat = test_profile("chat", "chat", "gpt-5.5");
        let image = test_profile("image", "image", "gpt-image-2");
        save_raw(&store, &[chat, image]).await.unwrap();
        store.set_setting(ACTIVE_KEY, "image").await.unwrap();

        assert_eq!(active_profile_id(&store).await, "chat");
        assert_eq!(profile_context_window(&store, "image").await, None);
        let decorated = decorated(&store).await;
        assert!(
            decorated
                .iter()
                .find(|profile| profile.id == "chat")
                .unwrap()
                .active
        );
        assert!(
            !decorated
                .iter()
                .find(|profile| profile.id == "image")
                .unwrap()
                .active
        );
        let _ = std::fs::remove_file(&tmp);
    }

    // The write-through cache must stay coherent: a set is readable without a
    // fresh keyring hit, and a delete reads back as absent (not the old value).
    // `cargo test` builds with debug_assertions, so the secret backend is the
    // dev secrets file in $HOME, never a real OS keyring; the UUID-scoped name
    // keeps concurrent or leftover runs sharing $HOME from colliding.
    #[test]
    fn secret_cache_write_through() {
        let name = format!(
            "model_key:__cache_coherence_test_{}__",
            uuid::Uuid::new_v4()
        );
        secret_set(&name, "sk-abc").unwrap();
        assert_eq!(secret_get(&name), "sk-abc");
        secret_del(&name).unwrap();
        assert_eq!(secret_get(&name), "");
    }

    #[test]
    fn normalize_endpoint_strips_version_and_api_suffixes() {
        assert_eq!(
            normalize_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com"
        );
        assert_eq!(
            normalize_endpoint("https://API.OpenAI.com/v1/"),
            "https://api.openai.com"
        );
        assert_eq!(
            normalize_endpoint("https://api.openai.com/v1/responses"),
            "https://api.openai.com"
        );
        assert_eq!(
            normalize_endpoint("https://api.deepseek.com"),
            "https://api.deepseek.com"
        );
        assert_eq!(
            normalize_endpoint("https://api.kimi.com/coding/v1"),
            "https://api.kimi.com/coding"
        );
        assert_eq!(
            normalize_endpoint("https://generativelanguage.googleapis.com/v1beta/openai"),
            "https://generativelanguage.googleapis.com"
        );
        assert!(same_endpoint(
            "https://generativelanguage.googleapis.com/v1beta",
            "https://generativelanguage.googleapis.com/v1beta/openai"
        ));
        assert!(same_endpoint(
            "https://api.openai.com",
            "https://api.openai.com/v1"
        ));
        assert!(!same_endpoint(
            "https://api.deepseek.com",
            "https://api.openai.com"
        ));
    }

    #[test]
    fn endpoint_suffix_is_normalized_and_joined_to_the_shared_root() {
        assert_eq!(
            normalize_endpoint_suffix(" anthropic/ ").unwrap(),
            "/anthropic"
        );
        assert_eq!(normalize_endpoint_suffix("/").unwrap(), "");
        assert_eq!(
            join_api_url("https://api.deepseek.com/", "/anthropic"),
            "https://api.deepseek.com/anthropic"
        );
        assert!(normalize_endpoint_suffix("https://other.example/v1").is_err());
        assert!(normalize_endpoint_suffix("/anthropic?version=1").is_err());
        assert!(normalize_endpoint_suffix("/../anthropic").is_err());
    }

    #[tokio::test]
    async fn runtime_configs_use_the_per_model_endpoint_suffix() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_model_endpoint_suffix_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();

        let mut anthropic = test_profile("anthropic", "deepseek-anthropic", "deepseek-chat");
        anthropic.provider = "anthropic".into();
        anthropic.api_url = "https://api.deepseek.com".into();
        anthropic.endpoint_suffix = "/anthropic".into();

        let mut image = test_profile("image", "image", "gpt-image-2");
        image.provider = "openai_responses".into();
        image.api_url = "https://api.openai.com".into();
        image.endpoint_suffix = "/v1/images/generations".into();

        save_raw(&store, &[anthropic, image]).await.unwrap();
        store.set_setting(ACTIVE_KEY, "anthropic").await.unwrap();
        store
            .set_setting(IMAGE_GENERATION_KEY, "image")
            .await
            .unwrap();

        assert_eq!(
            active_config(&store).await.1,
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(
            profile_llm(&store, "anthropic").await.unwrap().1,
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(
            image_generation_config(&store).await.unwrap().0,
            "https://api.openai.com/v1/images/generations"
        );

        drop(store);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn new_profile_inherits_sibling_key_on_the_same_endpoint() {
        let prefix = uuid::Uuid::new_v4();
        let existing_id = format!("{prefix}-a");
        let new_id = format!("{prefix}-b");
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
        secret_set(&secret_name(&existing_id), "sk-shared").unwrap();
        let mut existing = test_profile(&existing_id, "flash", "deepseek-v4-flash");
        existing.api_url = "https://api.deepseek.com".into();
        let mut added = test_profile(&new_id, "pro", "deepseek-v4-pro");
        added.api_url = "https://api.deepseek.com/".into();
        let added_url = added.api_url.clone();
        store_profile_key(&new_id, None, &added_url, &[existing, added]).unwrap();
        assert_eq!(key_for(&new_id), "sk-shared");
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
    }

    #[test]
    fn new_profile_does_not_inherit_a_key_from_another_endpoint() {
        let prefix = uuid::Uuid::new_v4();
        let existing_id = format!("{prefix}-a");
        let new_id = format!("{prefix}-b");
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
        secret_set(&secret_name(&existing_id), "sk-deepseek").unwrap();
        let mut existing = test_profile(&existing_id, "flash", "deepseek-v4-flash");
        existing.api_url = "https://api.deepseek.com".into();
        let mut added = test_profile(&new_id, "gpt", "gpt-5.5");
        added.api_url = "https://api.openai.com/v1".into();
        let added_url = added.api_url.clone();
        store_profile_key(&new_id, None, &added_url, &[existing, added]).unwrap();
        assert!(key_for(&new_id).is_empty());
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
    }

    #[test]
    fn codex_subscription_does_not_inherit_or_replace_a_sibling_key() {
        let prefix = uuid::Uuid::new_v4();
        let existing_id = format!("{prefix}-a");
        let new_id = format!("{prefix}-b");
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
        secret_set(&secret_name(&existing_id), "access-token").unwrap();
        let mut existing = test_profile(&existing_id, "codex", "gpt-5.5");
        existing.provider = "openai_codex".into();
        existing.api_url = "https://chatgpt.com/backend-api".into();
        let mut added = test_profile(&new_id, "codex-2", "gpt-5.5");
        added.provider = "openai_codex".into();
        added.api_url = "https://chatgpt.com/backend-api".into();
        let added_url = added.api_url.clone();
        store_profile_key(&new_id, Some("sk-pasted"), &added_url, &[existing, added]).unwrap();
        assert_eq!(key_for(&existing_id), "access-token");
        assert!(key_for(&new_id).is_empty());
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
    }

    #[test]
    fn chatgpt_sign_in_and_an_openai_api_key_on_the_same_url_stay_separate() {
        let prefix = uuid::Uuid::new_v4();
        let api_id = format!("{prefix}-api");
        let chatgpt_id = format!("{prefix}-chatgpt");
        let url = "https://api.openai.com/v1";
        let mut api = test_profile(&api_id, "api", "gpt-5.5");
        api.provider = "openai_responses".into();
        api.api_url = url.into();
        let mut chatgpt = test_profile(&chatgpt_id, "chatgpt", "gpt-5.5");
        chatgpt.provider = "openai_chatgpt".into();
        chatgpt.api_url = url.into();
        let profiles = [api, chatgpt];
        secret_set(&secret_name(&api_id), "sk-old").unwrap();
        // A new sign-in profile does not pick up the API key...
        store_profile_key(&chatgpt_id, None, url, &profiles).unwrap();
        assert!(key_for(&chatgpt_id).is_empty());
        // ...and rotating the API key leaves the sign-in token alone.
        secret_set(&secret_name(&chatgpt_id), "sk-old").unwrap();
        store_profile_key(&api_id, Some("sk-new"), url, &profiles).unwrap();
        assert_eq!(key_for(&chatgpt_id), "sk-old");
        let _ = secret_del(&secret_name(&api_id));
        let _ = secret_del(&secret_name(&chatgpt_id));
    }

    #[test]
    fn codex_account_pool_keeps_order_and_the_most_recently_refreshed_copy() {
        let ids = vec!["acct-a".to_string(), "acct-b".to_string()];
        assert_eq!(with_account_id(&ids, "acct-b"), ids);
        assert_eq!(
            with_account_id(&ids, "acct-c"),
            vec!["acct-a", "acct-b", "acct-c"]
        );
        assert_eq!(with_account_id(&[], "acct-a"), vec!["acct-a"]);
        let creds = |account: &str, expires_at_ms: i64, refresh: &str| {
            wisp_llm::codex_auth::CodexCredentials {
                access_token: format!("access-{refresh}"),
                refresh_token: refresh.into(),
                expires_at_ms,
                account_id: account.into(),
            }
        };
        let profile = creds("acct-a", 1_000, "profile-copy");
        assert_eq!(
            fresher_codex(profile.clone(), Some(creds("acct-a", 2_000, "pool-copy"))).refresh_token,
            "pool-copy"
        );
        assert_eq!(
            fresher_codex(profile.clone(), Some(creds("acct-a", 500, "pool-copy"))).refresh_token,
            "profile-copy"
        );
        assert_eq!(
            fresher_codex(profile.clone(), Some(creds("acct-b", 9_000, "other"))).refresh_token,
            "profile-copy"
        );
        assert_eq!(fresher_codex(profile, None).refresh_token, "profile-copy");
    }

    #[test]
    fn xai_api_key_profile_neither_inherits_nor_rotates_the_subscription_token() {
        let prefix = uuid::Uuid::new_v4();
        let oauth_id = format!("{prefix}-oauth");
        let api_id = format!("{prefix}-api");
        let _ = secret_del(&secret_name(&api_id));
        secret_set(&secret_name(&oauth_id), "xai-access-token").unwrap();
        let mut oauth = test_profile(&oauth_id, "grok", "grok-4.6");
        oauth.provider = "xai_oauth".into();
        oauth.api_url = "https://api.x.ai/v1".into();
        let mut api = test_profile(&api_id, "grok-api", "grok-4.6");
        api.api_url = "https://api.x.ai".into();
        let profiles = [oauth, api];
        store_profile_key(&api_id, None, "https://api.x.ai", &profiles).unwrap();
        assert!(key_for(&api_id).is_empty());
        secret_set(&secret_name(&api_id), "xai-access-token").unwrap();
        store_profile_key(&api_id, Some("xai-pasted"), "https://api.x.ai", &profiles).unwrap();
        assert_eq!(key_for(&oauth_id), "xai-access-token");
        assert_eq!(key_for(&api_id), "xai-pasted");
        let _ = secret_del(&secret_name(&oauth_id));
        let _ = secret_del(&secret_name(&api_id));
    }

    #[test]
    fn pasted_key_on_existing_profile_rotates_siblings_that_share_that_key() {
        let prefix = uuid::Uuid::new_v4();
        let first_id = format!("{prefix}-a");
        let second_id = format!("{prefix}-b");
        let _ = secret_del(&secret_name(&first_id));
        let _ = secret_del(&secret_name(&second_id));
        secret_set(&secret_name(&first_id), "sk-old").unwrap();
        secret_set(&secret_name(&second_id), "sk-old").unwrap();
        let mut first = test_profile(&first_id, "flash", "deepseek-v4-flash");
        first.api_url = "https://api.deepseek.com".into();
        let mut second = test_profile(&second_id, "pro", "deepseek-v4-pro");
        second.api_url = "https://api.deepseek.com/v1".into();
        let second_url = second.api_url.clone();
        store_profile_key(&second_id, Some("sk-new"), &second_url, &[first, second]).unwrap();
        assert_eq!(key_for(&first_id), "sk-new");
        assert_eq!(key_for(&second_id), "sk-new");
        let _ = secret_del(&secret_name(&first_id));
        let _ = secret_del(&secret_name(&second_id));
    }

    #[test]
    fn pasted_key_on_new_profile_does_not_overwrite_an_existing_batch() {
        let prefix = uuid::Uuid::new_v4();
        let existing_id = format!("{prefix}-a");
        let new_id = format!("{prefix}-b");
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
        secret_set(&secret_name(&existing_id), "sk-one").unwrap();
        let mut existing = test_profile(&existing_id, "flash", "deepseek-v4-flash");
        existing.api_url = "https://api.deepseek.com".into();
        let mut added = test_profile(&new_id, "pro", "deepseek-v4-pro");
        added.api_url = "https://api.deepseek.com".into();
        let added_url = added.api_url.clone();
        store_profile_key(&new_id, Some("sk-two"), &added_url, &[existing, added]).unwrap();
        assert_eq!(key_for(&existing_id), "sk-one");
        assert_eq!(key_for(&new_id), "sk-two");
        let _ = secret_del(&secret_name(&existing_id));
        let _ = secret_del(&secret_name(&new_id));
    }

    #[test]
    fn rotating_one_key_leaves_a_different_key_on_the_same_endpoint() {
        let prefix = uuid::Uuid::new_v4();
        let one_a = format!("{prefix}-a");
        let one_b = format!("{prefix}-b");
        let two_id = format!("{prefix}-c");
        for id in [&one_a, &one_b, &two_id] {
            let _ = secret_del(&secret_name(id));
        }
        secret_set(&secret_name(&one_a), "sk-one").unwrap();
        secret_set(&secret_name(&one_b), "sk-one").unwrap();
        secret_set(&secret_name(&two_id), "sk-two").unwrap();
        let mut first = test_profile(&one_a, "flash", "deepseek-v4-flash");
        first.api_url = "https://api.deepseek.com".into();
        let mut second = test_profile(&one_b, "pro", "deepseek-v4-pro");
        second.api_url = "https://api.deepseek.com".into();
        let mut other = test_profile(&two_id, "other", "deepseek-v4-flash");
        other.api_url = "https://api.deepseek.com".into();
        let first_url = first.api_url.clone();
        store_profile_key(
            &one_a,
            Some("sk-one-rotated"),
            &first_url,
            &[first, second, other],
        )
        .unwrap();
        assert_eq!(key_for(&one_a), "sk-one-rotated");
        assert_eq!(key_for(&one_b), "sk-one-rotated");
        assert_eq!(key_for(&two_id), "sk-two");
        for id in [&one_a, &one_b, &two_id] {
            let _ = secret_del(&secret_name(id));
        }
    }

    /// Restores each captured secret on drop (even when an assert panics), so
    /// the test never clobbers values a developer keeps in the shared dev
    /// secrets file.
    struct RestoreSecrets(Vec<(String, String)>);

    impl RestoreSecrets {
        fn capture(ids: &[&str]) -> Self {
            Self(
                ids.iter()
                    .map(|id| {
                        let secret = credential(id).unwrap().secret.to_string();
                        let prior = secret_get(&secret);
                        (secret, prior)
                    })
                    .collect(),
            )
        }
    }

    impl Drop for RestoreSecrets {
        fn drop(&mut self) {
            for (secret, prior) in &self.0 {
                if prior.is_empty() {
                    let _ = secret_del(secret);
                } else {
                    let _ = secret_set(secret, prior);
                }
            }
        }
    }

    // Storing a credential surfaces it in service_env under its env var;
    // clearing removes it; an unknown id is rejected. Registry ids are fixed
    // production names, so prior values are captured and restored on exit.
    #[test]
    fn credential_registry_roundtrip() {
        let _restore = RestoreSecrets::capture(&["ncbi_email"]);

        store_credential("ncbi_email", "me@lab.org").unwrap();
        assert!(credential_status()
            .iter()
            .any(|(id, ok)| id == "ncbi_email" && *ok));
        assert!(service_env()
            .iter()
            .any(|(k, v)| k == "NCBI_EMAIL" && v == "me@lab.org"));

        store_credential("ncbi_email", "  ").unwrap(); // blank clears
        assert!(!service_env().iter().any(|(k, _)| k == "NCBI_EMAIL"));

        assert!(store_credential("nonexistent", "x").is_err());
        // The InfiniSynapse and SCIMaster entries were removed: both needed
        // extra local software, so their ids are no longer credentials.
        for removed in ["infinisynapse_api_key", "scimaster_api_key"] {
            assert!(store_credential(removed, "sk-test").is_err(), "{removed}");
            assert!(credential_status().iter().all(|(id, _)| id != removed));
        }
    }

    #[tokio::test]
    async fn custom_credentials_keep_values_out_of_sqlite_and_join_service_env() {
        let tmp = std::env::temp_dir().join(format!(
            "wisp_custom_credentials_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let suffix = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .to_ascii_uppercase();
        let env_var = format!("WISP_CUSTOM_TEST_{suffix}");
        let secret = format!("custom-secret-{suffix}");

        assert!(
            add_custom_credential(&store, "MetaSo", "BAD-NAME", "secret")
                .await
                .unwrap_err()
                .contains("Environment variable")
        );
        assert!(
            add_custom_credential(&store, "Duplicate", "OPENALEX_API_KEY", "secret")
                .await
                .unwrap_err()
                .contains("already uses")
        );

        let saved = add_custom_credential(&store, "MetaSo", &env_var, &secret)
            .await
            .unwrap();
        assert!(saved.present);
        assert_eq!(saved.env_var, env_var);
        assert!(custom_credential_status(&store)
            .await
            .unwrap()
            .iter()
            .any(|credential| credential.id == saved.id && credential.present));
        assert!(service_env()
            .iter()
            .any(|(name, value)| name == &env_var && value == &secret));

        let raw = store
            .get_setting(CUSTOM_CREDENTIALS_KEY)
            .await
            .unwrap()
            .unwrap();
        assert!(raw.contains("MetaSo"));
        assert!(raw.contains(&env_var));
        assert!(!raw.contains(&secret));

        store_credential(&saved.id, "replacement").unwrap();
        assert!(service_env()
            .iter()
            .any(|(name, value)| name == &env_var && value == "replacement"));

        // Re-adding the same env var upserts the existing row instead of
        // erroring, even after its value was cleared (#335).
        store_credential(&saved.id, "").unwrap();
        let updated = add_custom_credential(&store, "MetaSo v2", &env_var, "second")
            .await
            .unwrap();
        assert_eq!(updated.id, saved.id);
        assert_eq!(updated.name, "MetaSo v2");
        assert!(updated.present);
        assert!(service_env()
            .iter()
            .any(|(name, value)| name == &env_var && value == "second"));
        assert_eq!(custom_credential_status(&store).await.unwrap().len(), 1);

        remove_custom_credential(&store, &saved.id).await.unwrap();
        assert!(custom_credential_status(&store).await.unwrap().is_empty());
        assert!(!service_env().iter().any(|(name, _)| name == &env_var));
        let _ = std::fs::remove_file(tmp);
    }

    // Profile ids are UUID-scoped: the secret backend here is the shared dev
    // secrets file, and `model_key:default` is a real profile's key name that
    // a fixed id would overwrite and then delete.
    #[tokio::test]
    async fn profile_key_reads_the_requested_profile() {
        let tmp =
            std::env::temp_dir().join(format!("wisp_profile_key_{}.sqlite", uuid::Uuid::new_v4()));
        let store = wisp_store::Store::open(&tmp).await.unwrap();
        let prefix = uuid::Uuid::new_v4();
        let first_id = format!("{prefix}-first");
        let second_id = format!("{prefix}-second");
        save_raw(
            &store,
            &[
                test_profile(&first_id, "deepseek", "deepseek-v4-pro"),
                test_profile(&second_id, "glm", "glm-5.2"),
            ],
        )
        .await
        .unwrap();
        secret_set(&secret_name(&first_id), "sk-first").unwrap();
        secret_set(&secret_name(&second_id), "sk-second").unwrap();

        let second = profile_key(&store, &second_id).await;
        let first = profile_key(&store, &first_id).await;
        let missing = profile_key(&store, &format!("{prefix}-missing")).await;

        // Clean up before asserting so a failure leaves nothing behind.
        let _ = secret_del(&secret_name(&first_id));
        let _ = secret_del(&secret_name(&second_id));
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(second.as_deref(), Some("sk-second"));
        assert_eq!(first.as_deref(), Some("sk-first"));
        assert_eq!(missing, None);
    }
}

fn default_send_user_agent() -> bool {
    true
}
