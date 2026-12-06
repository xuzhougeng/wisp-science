//! Bringing the WebView desktop's (Wisp 1.x) projects to this host. Nothing
//! of the 1.x installation is written to or opened: its database, and the
//! favorites library beside it, are first copied, with their write-ahead
//! logs, into this host's data folder, from which everything is then read,
//! so not even a `-wal` or `-shm` file appears beside the originals. Every
//! project is copied into a new folder the user chose, which must not be
//! its 1.x folder, inside it or around it (see [`crate::webview_copy`]); a
//! project the WebView keeps in its own database brings its records from
//! the copy, one that keeps its database in its folder brings that database
//! with the folder. The 1.x installation can go on opening all of it. The
//! WebView's settings that mean the same here come too, by group, never
//! over one made here, and so do those of each project copied and its
//! conversations. Its saved models come with their keys, which go from
//! the keychain to the keychain under this desktop's names.
//!
//! Its lists come by group as well, normally only while this desktop has none
//! of its own and each item only as it is: its own MCP servers and its
//! decision model, their secrets going from the keychain to the keychain;
//! its workflows and the quick actions that start them; and its
//! favorites. What this desktop cannot hold as the WebView has it stays
//! behind, and the reply says why. Media profiles can also join an existing
//! native library: source identities preserve earlier imports and deletions,
//! and native selections are never replaced.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use crate::desktop::SecretStore;
use crate::mcp::{McpServer, McpTransport};
use crate::media_generation::MediaImport;
use crate::quick_actions::QuickAction;
use crate::webview_copy::{
    copy_project, Candidate, CopyHooks, CopyRun, CopyStop, Placed, WebViewChoice, WebViewPlan,
    WebViewRefusal,
};
use crate::workflows::{AgentSettings, Workflow, WorkflowApproval, WorkflowTask};
use crate::Server;
use wisp_dto::media_generation::{
    ImageGenerationOptions, MediaConfiguration, MediaKind, VideoGenerationOptions,
};
use wisp_dto::{DecisionModelSettings, DecisionPreset, DECISION_PRESETS};
use wisp_store::LibraryRecord;

/// The folder in this host's data folder the copies of the WebView's
/// databases are made in, one folder for each listing or import, removed
/// when it is done.
const SCRATCH: &str = "webview-import";
/// The setting that says the first-launch offer to bring 1.x data over was
/// made, so it is not made again.
const IMPORT_OFFERED: &str = "desktop.webview_import_offered";

/// The WebView's saved models, kept as one JSON list.
const MODELS: &str = "model_profiles";
/// The id of the WebView's everyday model.
const ACTIVE_MODEL: &str = "active_model_id";
const SELECTION_POPUP: &str = "desktop.ui.selection_popup";
const APPEARANCE: &str = "appearance_prefs";
const NATIVE_APPEARANCE: &[&str] = &[
    "desktop.ui.appearance",
    "desktop.ui.light_palette",
    "desktop.ui.dark_palette",
    "desktop.ui.text_size",
    "desktop.ui.code_size",
    "desktop.ui.text_font",
    "desktop.ui.code_font",
];
const SEND_KEY: &str = "desktop.ui.send_key";
const RESUME_PROJECT: &str = "desktop.ui.resume_project";
const LANGUAGE: &str = "desktop.ui.language";
const NATIVE_NOTIFICATIONS: &[&str] = &[
    "desktop.ui.notifications",
    "desktop.ui.notification_sound",
    "desktop.ui.notification_tone",
];
const LEGACY_NOTIFICATIONS: &[&str] = &[
    "notifications_enabled",
    "notification_sound_enabled",
    "notification_sound",
];
const IMAGE_MODEL: &str = "image_generation_model_id";
const VIDEO_MODEL: &str = "video_generation_model_id";

/// The WebView's settings that mean the same here, in the groups they
/// are offered by: a group's name and its keys. The decision model, whose
/// keys are kept under other names, comes as one of [`LIST_GROUPS`].
pub const SETTING_GROUPS: &[(&str, &[&str])] = &[
    ("appearance", NATIVE_APPEARANCE),
    ("send_key", &[SEND_KEY]),
    ("selection_popup", &[SELECTION_POPUP]),
    ("notifications", NATIVE_NOTIFICATIONS),
    ("resume_project", &[RESUME_PROJECT]),
    ("language", &[LANGUAGE]),
    ("network", &["network_settings", "proxy_url"]),
    ("skills", &["disabled_skills", "skill_tags"]),
    ("connectors", &["disabled_connectors"]),
    ("experts", &["specialists"]),
    ("acp_agents", &["acp_agent_profiles"]),
    ("hooks", &["command_hooks"]),
    ("credentials", &["custom_credentials"]),
    ("browser", &["browser_url_filters"]),
    ("review", &["auto_review_default_enabled"]),
    ("failure_analysis", &["auto_failure_analysis"]),
    (
        "compaction",
        &[
            "auto_compact",
            "auto_compact_percent",
            "semantic_compact_idle_hours",
        ],
    ),
    ("continuing", &["auto_continue", "auto_continue_limit"]),
    ("memory", &["memory_enabled"]),
    ("follow_ups", &["follow_up_questions"]),
    ("update_check", &["update_check_enabled"]),
    ("pet", &["pet_enabled", "pet_directory"]),
    ("subagent_model", &["subagent_model_id"]),
];

/// The WebView's lists that come by what they hold, in the order they are
/// offered: its own MCP servers, the decision model, its workflows, its
/// quick actions and its favorites. Media profiles merge by source identity;
/// other lists come only while this desktop has none of its own.
pub const LIST_GROUPS: &[&str] = &[
    "mcp_servers",
    "decision_model",
    "media_generation",
    "workflows",
    "quick_actions",
    "favorites",
];

/// Where the WebView keeps its MCP servers, its decision model, its
/// workflows, its quick actions and its experts.
const WEBVIEW_MCP: &str = "mcp_connections";
const WEBVIEW_DECISION: &str = "decision_model";
const WEBVIEW_WORKFLOWS: &str = "workflow_templates";
const WEBVIEW_ACTIONS: &str = "quick_actions";
const WEBVIEW_EXPERTS: &str = "specialists";
/// The WebView's own workflows and quick action, made by its code and
/// not the user's; compiled workflows now come from the shared native catalog.
const BUILT_IN_WORKFLOWS: &[&str] = &wisp_core::builtin_workflows::IDS;
const BUILT_IN_ACTION: &str = wisp_dto::native_quick_actions::LITERATURE_ACTION_ID;
/// The WebView's favorites, beside its database.
const LIBRARY: &str = "library.sqlite";

/// Why one of the WebView's servers, workflows, quick actions or
/// favorites does not come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewHold {
    /// Its entry in the WebView's data could not be read.
    Unreadable,
    /// A program the WebView starts in a folder of its own; servers here
    /// start where the app does.
    OwnFolder,
    /// One of its tasks runs an activity on a host instead of an agent.
    Activity,
    /// One of its tasks is bound to skills.
    Skills,
    /// A task's named model was not available to this import.
    NamedModel,
    /// One of its tasks uses an unsupported executor.
    Executor,
    /// A task's ACP agent was not available to this import.
    AcpAgent(String),
    /// One of its tasks may do what agents here are not given: this.
    Capability(String),
    /// One of its tasks is done as an expert that is not here: its id.
    Expert(String),
    /// A quick action switched off in the WebView.
    Off,
    /// A quick action that starts one of the WebView's own workflows.
    BuiltInWorkflow,
    /// A quick action whose workflow does not come.
    NoWorkflow,
    /// One here, or one brought before it, has its name.
    NameTaken,
    /// The list here has no room for it.
    Full,
    /// This desktop refuses it as written, for this reason.
    Refused(String),
}

/// One of [`LIST_GROUPS`]: what of it comes, or came, and what stays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebViewGroup {
    pub group: String,
    /// The names of what comes, in order; for the decision model its
    /// service.
    pub items: Vec<String>,
    /// Of those, the ones that come without a secret the WebView kept
    /// for them, as the keychain did not give it: entered again here.
    pub without_secret: Vec<String>,
    /// What stays behind, by name, and why.
    pub held: Vec<(String, WebViewHold)>,
    /// Favorites saved from a conversation that is not here; their link
    /// to it is dropped, unless it comes along first.
    pub unlinked: usize,
}

/// A model the WebView saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewModel {
    pub id: String,
    pub name: String,
    /// The model's id at its provider.
    pub model: String,
    pub provider: String,
    /// Its key is in the keychain, or it is a subscription signed in to.
    pub has_key: bool,
    /// The WebView's everyday model.
    pub active: bool,
    /// A saved model with its id is already here.
    pub here: bool,
}

/// One saved model as the WebView keeps it; what is not needed here is
/// left out, and anything missing is empty.
#[derive(Default, Deserialize)]
#[serde(default)]
struct WebViewProfile {
    id: String,
    label: String,
    provider: String,
    api_url: String,
    endpoint_suffix: String,
    model: String,
    max_tokens: u64,
    context_window: u64,
    reasoning_effort: String,
    proxy_url: Option<String>,
    supports_vision: bool,
}

impl WebViewProfile {
    /// The fields this desktop saves a model with: the endpoint with its
    /// path, and the limits only when the WebView gave them.
    fn fields(&self) -> crate::desktop::ModelFields {
        let base = self.api_url.trim().trim_end_matches('/');
        let suffix = self.endpoint_suffix.trim().trim_matches('/');
        let limit = |value: u64| {
            if value == 0 {
                String::new()
            } else {
                value.to_string()
            }
        };
        crate::desktop::ModelFields {
            provider: self.provider.trim().to_owned(),
            api_url: if suffix.is_empty() {
                base.to_owned()
            } else {
                format!("{base}/{suffix}")
            },
            model: self.model.trim().to_owned(),
            max_context: limit(self.context_window),
            max_tokens: limit(self.max_tokens),
            reasoning_effort: self.reasoning_effort.trim().to_owned(),
            proxy: self
                .proxy_url
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            // The WebView saved `false` for every model nobody marked, so
            // only a model marked as seeing carries over; the rest follow
            // the catalog.
            sees: self.supports_vision.then_some(true),
        }
    }
}

/// Where the WebView keeps a saved model's key in the keychain.
fn webview_key(id: &str) -> String {
    format!("model_key:{id}")
}

/// The old desktop's media classification, shared by both import pickers.
/// Role flags indicate capability here; only the separate assignment settings
/// can select a profile. Model recognition is always exact, never by prefix.
fn media_profile_matches(entry: &Value, kind: MediaKind) -> bool {
    let model = entry
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let provider = entry
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let flag = |name| entry.get(name).and_then(Value::as_bool) == Some(true);
    match kind {
        MediaKind::Image => {
            flag("image_generation_capable")
                || flag("use_for_image_generation")
                || wisp_dto::is_gemini_provider(provider)
                || wisp_dto::is_image_generation_model(model)
        }
        MediaKind::Video => {
            flag("use_for_video_generation") || wisp_dto::is_video_generation_model(model)
        }
    }
}

fn media_profile_label(entry: &Value) -> String {
    ["label", "model", "id"]
        .into_iter()
        .filter_map(|field| entry.get(field).and_then(Value::as_str))
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// The WebView's saved models, each entry read on its own so one it
/// cannot read does not hide the rest, and its everyday model's id.
async fn webview_profiles(pool: &SqlitePool) -> Result<(Vec<WebViewProfile>, String)> {
    if !has_table(pool, "settings").await? {
        return Ok((Vec::new(), String::new()));
    }
    let read = |key: &'static str| async move {
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key=?")
            .bind(key)
            .fetch_optional(pool)
            .await
    };
    let assigned = [
        read(IMAGE_MODEL).await?.unwrap_or_default(),
        read(VIDEO_MODEL).await?.unwrap_or_default(),
    ];
    let profiles = read(MODELS)
        .await?
        .and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(&raw).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
            !assigned
                .iter()
                .any(|assigned| !assigned.is_empty() && assigned == id)
                && !MediaKind::ALL
                    .into_iter()
                    .any(|kind| media_profile_matches(entry, kind))
        })
        .filter_map(|entry| serde_json::from_value::<WebViewProfile>(entry).ok())
        .filter(|profile| !profile.id.trim().is_empty() && !profile.model.trim().is_empty())
        .collect();
    Ok((profiles, read(ACTIVE_MODEL).await?.unwrap_or_default()))
}

/// What the WebView has that can come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebViewData {
    pub projects: Vec<WebViewProject>,
    pub models: Vec<WebViewModel>,
    /// The groups of [`SETTING_GROUPS`] the WebView has made and this
    /// desktop has not, in that order.
    pub settings: Vec<String>,
    /// The groups of [`LIST_GROUPS`] the WebView has and this desktop
    /// has none of, in that order, each with what of it would come.
    pub groups: Vec<WebViewGroup>,
}

/// How an import went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebViewOutcome {
    pub projects: Vec<WebViewImport>,
    /// The ids of the saved models brought over.
    pub models: Vec<String>,
    /// The groups of settings brought over.
    pub settings: Vec<String>,
    /// The groups of [`LIST_GROUPS`] chosen, each with what came and
    /// what stayed.
    pub groups: Vec<WebViewGroup>,
    /// The import was cancelled: the project being copied was removed,
    /// the ones after it were not started, and no settings, models or
    /// lists came.
    pub cancelled: bool,
}

/// A project of the WebView desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewProject {
    pub id: String,
    pub name: String,
    /// Its folder, where the WebView has it.
    pub folder: String,
    /// Its conversations; `None` when it keeps its own database, which is
    /// not opened to count them.
    pub conversations: Option<usize>,
    /// It keeps its database in its folder.
    pub own_database: bool,
    pub starred: bool,
    /// A project with its id is already here.
    pub here: bool,
    /// Its folder is on this computer.
    pub folder_found: bool,
}

/// How bringing one project over went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewImport {
    pub id: String,
    pub name: String,
    /// Why it was not brought over; `None` when it was.
    pub error: Option<String>,
    /// The reason, when the destination or the copy was refused.
    pub refused: Option<WebViewRefusal>,
    /// The new folder it was copied to, when it was.
    pub destination: Option<PathBuf>,
    /// Paths of its folder that could not be copied: special files, and
    /// links the system would not make.
    pub skipped: Vec<String>,
}

impl WebViewImport {
    fn failed(project: &WebViewProject, refused: WebViewRefusal) -> Self {
        Self {
            refused: Some(refused.clone()),
            ..Self::error(project, refused.message())
        }
    }

    fn error(project: &WebViewProject, error: String) -> Self {
        Self {
            id: project.id.clone(),
            name: project.name.clone(),
            error: Some(error),
            refused: None,
            destination: None,
            skipped: Vec::new(),
        }
    }
}

/// A copy of the WebView's database, and of the favorites library beside
/// it, in this host's data folder, made without opening either (see
/// [`crate::webview_copy::snapshot_sqlite`]); everything is read from here.
/// Removed when dropped, after its connections are closed.
struct WebViewSnapshot {
    dir: PathBuf,
}

impl WebViewSnapshot {
    async fn take(data: &Path, database: &Path) -> Result<Self> {
        ensure!(
            database.is_file(),
            "No WebView database at {}",
            database.display()
        );
        let scratch = data.join(SCRATCH);
        sweep_stale(&scratch);
        let dir = scratch.join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir)?;
        let snapshot = Self { dir };
        let (source, target) = (database.to_path_buf(), snapshot.database());
        let library = (database.with_file_name(LIBRARY), snapshot.library());
        tokio::task::spawn_blocking(move || -> Result<()> {
            crate::webview_copy::snapshot_sqlite(&source, &target)
                .context("Cannot copy the WebView's database")?;
            // Favorites that cannot be copied are not offered.
            if library.0.is_file()
                && crate::webview_copy::snapshot_sqlite(&library.0, &library.1).is_err()
            {
                let _ = std::fs::remove_file(&library.1);
            }
            Ok(())
        })
        .await??;
        // The copies become single files, out of WAL, while nothing else has
        // them open: the store reads a snapshot only in rollback mode.
        single_file(&snapshot.database())
            .await
            .context("Cannot read the copy of the WebView's database")?;
        if snapshot.library().is_file() && single_file(&snapshot.library()).await.is_err() {
            let _ = std::fs::remove_file(snapshot.library());
        }
        Ok(snapshot)
    }

    fn database(&self) -> PathBuf {
        self.dir.join("wisp.sqlite")
    }

    fn library(&self) -> PathBuf {
        self.dir.join(LIBRARY)
    }
}

impl Drop for WebViewSnapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        if let Some(scratch) = self.dir.parent() {
            let _ = std::fs::remove_dir(scratch);
        }
    }
}

/// Removes copies an earlier listing or import left behind, when it was
/// cut off, an hour after they were made; a copy in use is never that old.
fn sweep_stale(scratch: &Path) {
    let Ok(entries) = std::fs::read_dir(scratch) else {
        return;
    };
    let hour = std::time::Duration::from_secs(3600);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|made| made.elapsed().ok())
            .is_some_and(|age| age > hour);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Folds a copied database's write-ahead log into it and leaves it in
/// rollback-journal mode, as one file.
async fn single_file(database: &Path) -> Result<()> {
    let options = SqliteConnectOptions::new()
        .filename(database)
        .journal_mode(SqliteJournalMode::Delete);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    pool.close().await;
    Ok(())
}

/// A connection to a copy of the WebView's database, which this host owns,
/// kept out of WAL.
async fn open_copy(database: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(database)
        .journal_mode(SqliteJournalMode::Delete)
        .busy_timeout(std::time::Duration::from_secs(5));
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .context("Cannot read the WebView's database")
}

async fn has_table(pool: &SqlitePool, table: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
    )
    .bind(table)
    .fetch_one(pool)
    .await?)
}

/// The projects in a WebView database, its hidden ones left out, starred
/// first and then by name. Nothing is written.
async fn projects(pool: &SqlitePool) -> Result<Vec<WebViewProject>> {
    ensure!(
        has_table(pool, "projects").await?,
        "This is not a Wisp database"
    );
    let own: HashSet<String> = if has_table(pool, "project_locations").await? {
        sqlx::query_scalar("SELECT project_id FROM project_locations")
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect()
    } else {
        HashSet::new()
    };
    let starred: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name='starred')",
    )
    .fetch_one(pool)
    .await?;
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(&format!(
        "SELECT id, COALESCE(name,''), COALESCE(workspace_dir,''), {} FROM projects \
         WHERE id NOT LIKE 'assistant:%' AND id NOT LIKE 'scratch:%'",
        if starred { "starred" } else { "0" }
    ))
    .fetch_all(pool)
    .await?;
    let mut found = Vec::with_capacity(rows.len());
    for (id, name, folder, starred) in rows {
        let own_database = own.contains(&id);
        // Conversations as the list counts them: one begun, or named.
        let conversations = if own_database {
            None
        } else {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM frames f WHERE f.project_id=? AND f.parent_frame_id=f.id \
                 AND f.exploration_id IS NULL AND (f.title IS NOT NULL OR EXISTS( \
                 SELECT 1 FROM messages m WHERE m.frame_id=f.id AND m.role='user'))",
            )
            .bind(&id)
            .fetch_one(pool)
            .await
            .ok()
            .map(|count| count.max(0) as usize)
        };
        found.push(WebViewProject {
            folder_found: !folder.is_empty() && Path::new(&folder).is_dir(),
            id,
            name,
            folder,
            conversations,
            own_database,
            starred,
            here: false,
        });
    }
    found.sort_by(|a, b| {
        b.starred
            .cmp(&a.starred)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(found)
}

/// The WebView's values for the keys of [`SETTING_GROUPS`] and of its
/// lists.
async fn setting_values(pool: &SqlitePool) -> Result<HashMap<String, String>> {
    let mut values = HashMap::new();
    if !has_table(pool, "settings").await? {
        return Ok(values);
    }
    let lists = [
        WEBVIEW_MCP,
        WEBVIEW_DECISION,
        WEBVIEW_WORKFLOWS,
        WEBVIEW_ACTIONS,
        MODELS,
        IMAGE_MODEL,
        VIDEO_MODEL,
        APPEARANCE,
        "resume_last_session",
        "locale",
    ];
    for key in SETTING_GROUPS
        .iter()
        .flat_map(|(_, keys)| keys.iter())
        .chain(lists.iter())
        .chain(LEGACY_NOTIFICATIONS.iter())
    {
        let value: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key=?")
            .bind(key)
            .fetch_optional(pool)
            .await?;
        if let Some(value) = value {
            values.insert((*key).to_owned(), value);
        }
    }
    // Convert only explicit legacy values. Native-prefixed keys in the source
    // database are not a substitute for its actual appearance preferences.
    let appearance = native_appearance(values.get(APPEARANCE).map(String::as_str));
    for key in NATIVE_APPEARANCE
        .iter()
        .copied()
        .chain([SEND_KEY, SELECTION_POPUP])
    {
        values.remove(key);
    }
    values.extend(
        appearance
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    );
    let notifications = native_notifications(&values);
    for key in NATIVE_NOTIFICATIONS {
        values.remove(*key);
    }
    values.extend(
        notifications
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    );
    values.remove(LANGUAGE);
    if let Some(value) = native_language(values.get("locale").map(String::as_str)) {
        values.insert(LANGUAGE.into(), value.into());
    }
    values.remove(RESUME_PROJECT);
    if let Some(value) = values
        .get("resume_last_session")
        .and_then(|v| v.trim().parse::<bool>().ok())
    {
        values.insert(RESUME_PROJECT.into(), value.to_string());
    }
    // Read only snapshots referenced by the templates being offered. Draft
    // conversion sources and unrelated settings stay in the old database.
    let template_ids: Vec<String> = entries(values.get(WEBVIEW_WORKFLOWS))
        .into_iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    for id in template_ids {
        let key = format!("workflow_source:{id}");
        let value: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key=?")
            .bind(&key)
            .fetch_optional(pool)
            .await?;
        if let Some(value) = value {
            values.insert(key, value);
        }
    }
    Ok(values)
}

/// Only explicit supported legacy choices are imported. Missing/invalid values
/// do not turn an OS-derived language into a newly saved native preference.
fn native_language(value: Option<&str>) -> Option<&'static str> {
    match value.map(str::trim) {
        Some("en") => Some("en"),
        Some("zh" | "zh-CN" | "zh-TW") => Some("zh"),
        _ => None,
    }
}

fn native_notifications(values: &HashMap<String, String>) -> Vec<(&'static str, String)> {
    let mut mapped = Vec::new();
    for index in 0..2 {
        if let Some(value) = values
            .get(LEGACY_NOTIFICATIONS[index])
            .and_then(|v| v.trim().parse::<bool>().ok())
        {
            mapped.push((NATIVE_NOTIFICATIONS[index], value.to_string()));
        }
    }
    if let Some(value) = values
        .get(LEGACY_NOTIFICATIONS[2])
        .and_then(|v| wisp_dto::notification_sounds::imported(v))
    {
        mapped.push((NATIVE_NOTIFICATIONS[2], value.to_owned()));
    }
    mapped
}

fn native_appearance(appearance: Option<&str>) -> Vec<(&'static str, String)> {
    use wisp_dto::native_appearance::{FontSize, DARK_PALETTES, LIGHT_PALETTES};
    let Some(Value::Object(appearance)) = appearance.and_then(|raw| serde_json::from_str(raw).ok())
    else {
        return Vec::new();
    };
    let mut mapped = Vec::new();
    for (source, target, choices) in [
        (
            "theme",
            NATIVE_APPEARANCE[0],
            &["system", "light", "dark"][..],
        ),
        ("light_palette", NATIVE_APPEARANCE[1], LIGHT_PALETTES),
        ("dark_palette", NATIVE_APPEARANCE[2], DARK_PALETTES),
    ] {
        if let Some(value) = appearance
            .get(source)
            .and_then(Value::as_str)
            .and_then(|value| {
                choices
                    .iter()
                    .find(|choice| choice.eq_ignore_ascii_case(value.trim()))
            })
        {
            mapped.push((target, (*value).to_owned()));
        }
    }
    for (source, target) in [
        ("ui_font_size", NATIVE_APPEARANCE[3]),
        ("code_font_size", NATIVE_APPEARANCE[4]),
    ] {
        if let Some(size) = appearance
            .get(source)
            .and_then(Value::as_u64)
            .filter(|n| *n <= 30)
            .and_then(|n| FontSize::pixels(n as f32))
        {
            mapped.push((target, size.saved()));
        }
    }
    for (source, target) in [
        ("ui_font_family", NATIVE_APPEARANCE[5]),
        ("code_font_family", NATIVE_APPEARANCE[6]),
    ] {
        if let Some(font) = appearance
            .get(source)
            .and_then(Value::as_str)
            .filter(|font| font.chars().count() <= 100 && !font.chars().any(char::is_control))
        {
            mapped.push((target, font.trim().to_owned()));
        }
    }
    if let Some(enabled) = appearance
        .get("send_with_modifier")
        .and_then(Value::as_bool)
    {
        mapped.push((
            SEND_KEY,
            if enabled { "modifier_enter" } else { "enter" }.into(),
        ));
    }
    if let Some(enabled) = appearance
        .get("selection_popup_enabled")
        .and_then(Value::as_bool)
    {
        mapped.push((SELECTION_POPUP, enabled.to_string()));
    }
    mapped
}

/// The groups that can come: the WebView has made one of their settings
/// and this desktop none.
async fn offered(
    store: &wisp_store::Store,
    values: &HashMap<String, String>,
) -> Result<Vec<String>> {
    let mut groups = Vec::new();
    for (group, keys) in SETTING_GROUPS {
        if !keys.iter().any(|key| values.contains_key(*key)) {
            continue;
        }
        let mut here = false;
        for key in *keys {
            here |= store.get_setting(key).await?.is_some();
        }
        if !here {
            groups.push((*group).to_owned());
        }
    }
    Ok(groups)
}

/// The settings that belong to one project or to one of its
/// conversations: their keys end in its id after a colon, or name the
/// conversation's ACP options.
async fn project_settings(pool: &SqlitePool, project: &str) -> Result<Vec<(String, String)>> {
    if !has_table(pool, "settings").await? {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_as(
        "SELECT key, value FROM settings WHERE substr(key, -length(?1) - 1) = ':' || ?1 \
         UNION \
         SELECT s.key, s.value FROM settings s JOIN frames f ON f.project_id = ?1 \
         WHERE substr(s.key, -length(f.id) - 1) = ':' || f.id \
            OR substr(s.key, 1, length(f.id) + 20) = 'acp.config_options.' || f.id || '.'",
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

/// Registers a project whose folder was copied to `destination` from the
/// copy of the WebView's database: one that keeps its own database brings
/// it in its folder; one kept in the WebView's database brings its records,
/// and its settings and its conversations' unless set here.
async fn register(
    store: &wisp_store::Store,
    copy: &wisp_store::Store,
    rows: &SqlitePool,
    data: &Path,
    scratch: &Path,
    project: &WebViewProject,
    destination: &Path,
) -> Result<()> {
    if project.own_database {
        let id = crate::project_archive::import_project_folder(store, data, destination, None)
            .await
            .map_err(anyhow::Error::msg)?;
        ensure!(
            id == project.id,
            "Its folder holds another project's database"
        );
    } else {
        let records = scratch.join(format!("project-{}.sqlite", uuid::Uuid::new_v4()));
        copy.export_project_database(&project.id, &records).await?;
        let imported = store
            .import_project_database(&records, &project.id, destination)
            .await;
        let _ = std::fs::remove_file(&records);
        imported?;
        // A copy leaves its settings behind; they come here unless set.
        for (key, value) in project_settings(rows, &project.id).await? {
            if store.get_setting(&key).await?.is_none() {
                store.set_setting(&key, &value).await?;
            }
        }
    }
    if project.starred {
        let _ = store.set_project_starred(&project.id, true).await;
    }
    Ok(())
}

/// What of one of [`LIST_GROUPS`] would come, each item with what it is
/// here, and what stays.
struct Planned<T> {
    group: &'static str,
    items: Vec<(String, T)>,
    without_secret: Vec<String>,
    held: Vec<(String, WebViewHold)>,
    unlinked: usize,
}

impl<T> Planned<T> {
    fn new(group: &'static str) -> Self {
        Self {
            group,
            items: Vec::new(),
            without_secret: Vec::new(),
            held: Vec::new(),
            unlinked: 0,
        }
    }

    fn hold(&mut self, name: impl Into<String>, why: WebViewHold) {
        self.held.push((name.into(), why));
    }

    /// The WebView has nothing of it.
    fn is_empty(&self) -> bool {
        self.items.is_empty() && self.held.is_empty()
    }

    fn shown(&self) -> WebViewGroup {
        WebViewGroup {
            group: self.group.to_owned(),
            items: self.items.iter().map(|(name, _)| name.clone()).collect(),
            without_secret: self.without_secret.clone(),
            held: self.held.clone(),
            unlinked: self.unlinked,
        }
    }
}

/// The entries of a list the WebView keeps as JSON, each to be read on its
/// own so one that cannot be read does not hide the rest.
fn entries(raw: Option<&String>) -> Vec<Value> {
    raw.and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
        .unwrap_or_default()
}

/// The name an entry gives itself, to say which one stays.
fn entry_name(entry: &Value) -> String {
    entry
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// One of the WebView's MCP servers as it keeps it: names of variables
/// and headers only, their values in the keychain.
#[derive(Deserialize)]
struct WebViewServer {
    id: String,
    name: String,
    enabled: bool,
    transport: WebViewTransport,
    #[serde(default)]
    proxy_url: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WebViewTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<WebViewSlot>,
        #[serde(default)]
        cwd: Option<String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: Vec<WebViewSlot>,
        #[serde(default)]
        auth: Option<String>,
    },
}

/// A variable or header the WebView names. `value` is only there in a
/// database the WebView has not opened since it moved values into the
/// keychain.
#[derive(Default, Deserialize)]
#[serde(default)]
struct WebViewSlot {
    name: String,
    value: Option<String>,
}

/// One of the WebView's servers as it is kept here, with the values of
/// its variables or headers the keychain gave, and the names it did not
/// give a value for.
struct PlannedServer {
    server: McpServer,
    values: BTreeMap<String, String>,
    missing: Vec<String>,
    oauth_credential: Option<wisp_mcp::oauth::Credential>,
}

/// One of the WebView's servers as this desktop keeps it, or why it
/// cannot be. A value is read from the WebView's keychain entry, or from
/// a database older than those; one there is not or that a form would
/// refuse is missing.
fn plan_server(
    entry: WebViewServer,
    secrets: &dyn SecretStore,
) -> std::result::Result<PlannedServer, WebViewHold> {
    use wisp_store::mcp_secrets::{env_secret_name, header_secret_name};
    let id = entry.id.trim().to_owned();
    if id.is_empty() {
        return Err(WebViewHold::Unreadable);
    }
    let (transport, slots, program, oauth) = match entry.transport {
        WebViewTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => (
            McpTransport::Stdio {
                command,
                args,
                cwd: cwd.filter(|path| !path.trim().is_empty()),
            },
            env,
            true,
            false,
        ),
        WebViewTransport::Http { url, headers, auth } => {
            let oauth = match auth.as_deref().map(str::trim).unwrap_or_default() {
                "" | "none" => false,
                "oauth" => true,
                _ => return Err(WebViewHold::Unreadable),
            };
            (McpTransport::Http { url }, headers, false, oauth)
        }
    };
    let what = if program { "variable" } else { "header" };
    let mut names = BTreeSet::new();
    for slot in &slots {
        let name = slot.name.trim();
        if name.is_empty() || (oauth && name.eq_ignore_ascii_case("authorization")) {
            continue;
        }
        let valid = if program {
            crate::mcp::valid_env_name(name)
        } else {
            crate::mcp::valid_header_name(name)
        };
        if !valid {
            return Err(WebViewHold::Refused(format!(
                "\"{name}\" cannot be the name of a {what}"
            )));
        }
        names.insert(name.to_owned());
    }
    if names.len() > 32 {
        return Err(WebViewHold::Refused(format!("Keep to 32 {what}s")));
    }
    let mut values = BTreeMap::new();
    let mut missing = Vec::new();
    for name in &names {
        let kept = if program {
            env_secret_name(&id, name)
        } else {
            header_secret_name(&id, name)
        };
        let usable = |value: String| {
            let value = value.trim().to_owned();
            (!value.is_empty() && crate::mcp::valid_value(&value)).then_some(value)
        };
        let value = secrets.get(&kept).and_then(usable).or_else(|| {
            slots
                .iter()
                .find(|slot| slot.name.trim() == name)
                .and_then(|slot| slot.value.clone())
                .and_then(usable)
        });
        match value {
            Some(value) => {
                values.insert(name.clone(), value);
            }
            None => missing.push(name.clone()),
        }
    }
    let proxy = crate::network::own_route("Route", &entry.proxy_url)
        .map_err(|error| WebViewHold::Refused(error.to_string()))?;
    let names: Vec<String> = names.into_iter().collect();
    let (env, headers) = if program {
        (names, Vec::new())
    } else {
        (Vec::new(), names)
    };
    let oauth_credential = if let McpTransport::Http { url } = &transport {
        oauth
            .then(|| secrets.get(&format!("mcp_oauth:{id}")))
            .flatten()
            .and_then(|raw| wisp_mcp::oauth::Credential::from_legacy(&raw, url).ok())
    } else {
        None
    };
    if oauth && oauth_credential.is_none() {
        missing.push("OAuth sign-in".into());
    }
    let server = McpServer {
        oauth,
        id,
        name: entry.name.trim().to_owned(),
        enabled: entry.enabled,
        transport,
        env,
        headers,
        proxy,
    };
    server
        .validate()
        .map_err(|error| WebViewHold::Refused(error.to_string()))?;
    Ok(PlannedServer {
        server,
        values,
        missing,
        oauth_credential,
    })
}

/// The WebView's MCP servers that come, in its order: a server named
/// like one before it stays.
fn plan_servers(raw: Option<&String>, secrets: &dyn SecretStore) -> Planned<PlannedServer> {
    let mut plan: Planned<PlannedServer> = Planned::new("mcp_servers");
    for entry in entries(raw) {
        let name = entry_name(&entry);
        let planned = serde_json::from_value::<WebViewServer>(entry)
            .map_err(|_| WebViewHold::Unreadable)
            .and_then(|entry| plan_server(entry, secrets));
        match planned {
            Err(why) => plan.hold(name, why),
            Ok(planned) => {
                let slug = planned.server.slug();
                if plan
                    .items
                    .iter()
                    .any(|(_, other)| other.server.slug() == slug)
                {
                    plan.hold(name, WebViewHold::NameTaken);
                    continue;
                }
                if !planned.missing.is_empty() {
                    plan.without_secret.push(planned.server.name.clone());
                }
                plan.items.push((planned.server.name.clone(), planned));
            }
        }
    }
    plan
}

/// Where the WebView keeps a decision model service's key: TypeSafe's
/// under the name it had before the decision model was a setting.
fn webview_decision_key(preset: &str) -> String {
    if preset == "typesafe" {
        "typesafe_api_key".into()
    } else {
        format!("decision_api_key:{preset}")
    }
}

/// The WebView's decision model as it reads it, with the keys the
/// keychain gives for its services; `None` when it has none: never
/// saved, and no TypeSafe key that switches it on.
fn plan_decision(
    raw: Option<&String>,
    secrets: &dyn SecretStore,
) -> Option<Planned<(DecisionModelSettings, Vec<(String, String)>)>> {
    let keys: Vec<(String, String)> = DECISION_PRESETS
        .iter()
        .filter_map(|preset| {
            let key = secrets.get(&webview_decision_key(preset.id))?;
            let key = crate::decision_model::usable_key(&key)?.to_owned();
            Some((preset.id.to_owned(), key))
        })
        .collect();
    let saved = raw
        .and_then(|raw| serde_json::from_str::<DecisionModelSettings>(raw).ok())
        .filter(|saved| DecisionPreset::find(&saved.preset).is_some());
    let settings = match saved {
        Some(saved) => saved,
        // As the WebView reads it: TypeSafe, on when its key is there.
        None => {
            let mut first = DecisionModelSettings::from_preset(DecisionPreset::find("typesafe")?);
            first.enabled = keys.iter().any(|(preset, _)| preset == "typesafe");
            if raw.is_none() && !first.enabled {
                return None;
            }
            first
        }
    };
    let mut plan = Planned::new("decision_model");
    let name = settings.preset.clone();
    match crate::decision_model::checked(settings) {
        Err(error) => plan.hold(name, WebViewHold::Refused(error.to_string())),
        Ok(settings) => {
            let needed = DecisionPreset::find(&settings.preset).is_some_and(|preset| {
                settings.enabled
                    && preset.key_required
                    && !keys.iter().any(|(kept, _)| kept == preset.id)
            });
            if needed {
                plan.without_secret.push(name.clone());
            }
            plan.items.push((name, (settings, keys)));
        }
    }
    Some(plan)
}

/// One of the WebView's workflow templates as it keeps it. Every field
/// it can have is named, so one this reading does not know refuses it
/// rather than being lost.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebViewTemplate {
    id: String,
    name: String,
    /// Library metadata, kept independently of the execution proposal.
    #[serde(default)]
    description: String,
    proposal: WebViewProposal,
    #[serde(default)]
    builtin: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebViewProposal {
    goal: String,
    #[serde(default)]
    context: String,
    approval_policy: WorkflowApproval,
    tasks: Vec<WebViewTask>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebViewTask {
    id: String,
    instruction: String,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    task_kind: wisp_core::WorkflowTaskKind,
    #[serde(default)]
    run_activity: Option<Value>,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    skill_ids: Vec<String>,
    #[serde(default)]
    specialist_id: Option<String>,
    #[serde(default)]
    output_schema: Option<Value>,
    #[serde(default)]
    isolated: bool,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    model_tier: Option<wisp_core::ModelTier>,
    #[serde(default)]
    executor: Option<WebViewExecutor>,
    #[serde(default)]
    budget: Option<WebViewBudget>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebViewExecutor {
    kind: String,
    #[serde(default)]
    profile_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebViewBudget {
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    max_tool_calls: Option<u32>,
    #[serde(default)]
    max_cost_microunits: Option<u64>,
}

/// A WebView template as a workflow of this desktop that does what it
/// does, or why there is none: agents with supported grants, or local method
/// searches with their frozen-spec input binding. Tasks are put in an
/// order in which each needs only tasks before it, the template's order
/// kept where it can be, and titled from their ids.
fn workflow_of(
    template: WebViewTemplate,
    experts: &HashSet<String>,
    profiles: &HashSet<String>,
    acp_agents: &HashSet<String>,
) -> std::result::Result<Workflow, WebViewHold> {
    let proposal = template.proposal;
    let tasks = &proposal.tasks;
    for task in tasks {
        match (task.task_kind, &task.run_activity) {
            (wisp_core::WorkflowTaskKind::Agent, None) => {}
            (wisp_core::WorkflowTaskKind::RunActivity, Some(raw)) => {
                let activity: wisp_dto::RunActivityProposal =
                    serde_json::from_value(raw.clone()).map_err(|_| WebViewHold::Activity)?;
                if activity.activity != "method_search"
                    || activity.context_id != "local"
                    || activity.spec_output_pointer != "method_search_spec_artifact_version_id"
                    || raw.as_object().is_none_or(|fields| {
                        fields.keys().any(|key| {
                            ![
                                "activity",
                                "context_id",
                                "input_task_id",
                                "spec_output_pointer",
                                "max_candidates",
                                "max_wall_seconds",
                                "max_evaluator_seconds",
                                "max_cost_microunits",
                            ]
                            .contains(&key.as_str())
                        })
                    })
                {
                    return Err(WebViewHold::Activity);
                }
                if !task.capabilities.is_empty()
                    || task.specialist_id.is_some()
                    || task.output_schema.is_some()
                    || task.isolated
                    || task.model_id.is_some()
                    || task.model_tier.is_some()
                    || task.executor.is_some()
                    || task.budget.is_some()
                    || task.timeout_secs.is_some()
                {
                    return Err(WebViewHold::Refused(
                        "A method search also selects agent settings".into(),
                    ));
                }
            }
            _ => return Err(WebViewHold::Activity),
        }
        if !task.skill_ids.is_empty() {
            return Err(WebViewHold::Skills);
        }
        if task
            .model_id
            .as_deref()
            .is_some_and(|model| !model.trim().is_empty() && !profiles.contains(model.trim()))
        {
            return Err(WebViewHold::NamedModel);
        }
        match &task.executor {
            None => {}
            Some(executor)
                if executor.kind == "native"
                    && executor
                        .profile_id
                        .as_deref()
                        .is_none_or(|profile| profile.trim().is_empty()) => {}
            Some(executor) if executor.kind == "acp" => {
                let id = executor.profile_id.as_deref().unwrap_or_default().trim();
                if id.is_empty() || !acp_agents.contains(id) {
                    return Err(WebViewHold::AcpAgent(id.into()));
                }
                if task.model_tier.is_some()
                    || task
                        .model_id
                        .as_deref()
                        .is_some_and(|id| !id.trim().is_empty())
                {
                    return Err(WebViewHold::Refused(
                        "An ACP task also selects a native model".into(),
                    ));
                }
            }
            Some(executor) if executor.kind == "external" => return Err(WebViewHold::Executor),
            Some(_) => return Err(WebViewHold::Unreadable),
        }
        if let Some(capability) = task
            .capabilities
            .iter()
            .map(|capability| capability.trim())
            .find(|capability| !crate::workflows::CAPABILITIES.contains(capability))
        {
            return Err(WebViewHold::Capability(capability.to_owned()));
        }
        if let Some(expert) = task
            .specialist_id
            .as_deref()
            .map(str::trim)
            .filter(|expert| !expert.is_empty() && !experts.contains(*expert))
        {
            return Err(WebViewHold::Expert(expert.to_owned()));
        }
    }
    let unique: HashSet<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    if unique.len() != tasks.len() {
        return Err(WebViewHold::Unreadable);
    }
    let mut order: Vec<usize> = Vec::with_capacity(tasks.len());
    while order.len() < tasks.len() {
        let before = order.len();
        for (index, task) in tasks.iter().enumerate() {
            let ready = !order.contains(&index)
                && task
                    .depends_on
                    .iter()
                    .all(|needed| order.iter().any(|placed| &tasks[*placed].id == needed));
            if ready {
                order.push(index);
            }
        }
        // A task that needs one that is not there, or a circle.
        if order.len() == before {
            return Err(WebViewHold::Unreadable);
        }
    }
    let place = |id: &str| order.iter().position(|index| tasks[*index].id == id);
    let converted = order
        .iter()
        .map(|&index| {
            let task = &tasks[index];
            let method_search = task
                .run_activity
                .as_ref()
                .map(|raw| {
                    let activity: wisp_dto::RunActivityProposal =
                        serde_json::from_value(raw.clone()).map_err(|_| WebViewHold::Activity)?;
                    Ok(wisp_dto::WorkflowMethodSearch {
                        input_task: place(&activity.input_task_id).ok_or(WebViewHold::Activity)?,
                        max_candidates: activity.max_candidates,
                        max_wall_seconds: activity.max_wall_seconds,
                        max_evaluator_seconds: activity.max_evaluator_seconds,
                        max_cost_microunits: activity.max_cost_microunits,
                    })
                })
                .transpose()?;
            Ok(WorkflowTask {
                id: task.id.clone(),
                method_search,
                title: crate::workflows::task_title(&task.id),
                instructions: task.instruction.clone(),
                after: task.depends_on.iter().filter_map(|id| place(id)).collect(),
                capabilities: task
                    .capabilities
                    .iter()
                    .map(|capability| capability.trim().to_owned())
                    .collect(),
                agent: AgentSettings {
                    expert: task
                        .specialist_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|expert| !expert.is_empty())
                        .map(str::to_owned),
                    model: task.model_tier.filter(|_| {
                        task.model_id
                            .as_deref()
                            .unwrap_or_default()
                            .trim()
                            .is_empty()
                    }),
                    profile_id: task
                        .model_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    acp_agent_id: task
                        .executor
                        .as_ref()
                        .filter(|executor| executor.kind == "acp")
                        .and_then(|executor| executor.profile_id.as_deref())
                        .map(|id| id.trim().to_owned()),
                    output_schema: task.output_schema.clone(),
                    isolated: task.isolated,
                    max_tokens: task.budget.as_ref().and_then(|budget| budget.max_tokens),
                    max_tool_calls: task
                        .budget
                        .as_ref()
                        .and_then(|budget| budget.max_tool_calls),
                    max_cost_microunits: task
                        .budget
                        .as_ref()
                        .and_then(|budget| budget.max_cost_microunits),
                    timeout_secs: task.timeout_secs,
                },
            })
        })
        .collect::<std::result::Result<Vec<_>, WebViewHold>>()?;
    let id = template.id.trim().to_owned();
    if id.is_empty() {
        return Err(WebViewHold::Unreadable);
    }
    crate::workflows::checked(&Workflow {
        id,
        name: template.name,
        description: template.description,
        goal: proposal.goal,
        tasks: converted,
        context: proposal.context,
        approval: proposal.approval_policy,
        conversion: None,
    })
    .map_err(|error| WebViewHold::Refused(error.to_string()))
}

/// The same validated graph conversion for compiled shared templates and imported
/// records. This is data conversion only; no browser runtime participates.
pub(crate) fn workflow_from_contract(template: wisp_dto::WorkflowTemplate) -> Result<Workflow> {
    let template = serde_json::from_value(serde_json::to_value(template)?)?;
    workflow_of(template, &HashSet::new(), &HashSet::new(), &HashSet::new())
        .map_err(|reason| anyhow::anyhow!("Unsupported compiled workflow: {reason:?}"))
}

/// The WebView's own workflows that come after the workflows `here`, in
/// its order; its built-in ones are its own and are left out.
fn plan_workflows(
    raw: Option<&String>,
    values: &HashMap<String, String>,
    here: &[Workflow],
    experts: &HashSet<String>,
    profiles: &HashSet<String>,
    acp_agents: &HashSet<String>,
) -> Planned<Workflow> {
    let mut plan = Planned::new("workflows");
    let ids: HashSet<&str> = here.iter().map(|workflow| workflow.id.as_str()).collect();
    let mut names: HashSet<String> = here
        .iter()
        .map(|workflow| workflow.name.to_lowercase())
        .collect();
    let mut room = crate::workflows::LIMIT.saturating_sub(
        here.iter()
            .filter(|workflow| !workflow.is_builtin())
            .count(),
    );
    for entry in entries(raw) {
        let name = entry_name(&entry);
        let Ok(template) = serde_json::from_value::<WebViewTemplate>(entry) else {
            plan.hold(name, WebViewHold::Unreadable);
            continue;
        };
        if template.builtin || BUILT_IN_WORKFLOWS.contains(&template.id.trim()) {
            continue;
        }
        let mut workflow = match workflow_of(template, experts, profiles, acp_agents) {
            Ok(workflow) => workflow,
            Err(why) => {
                plan.hold(name, why);
                continue;
            }
        };
        if let Some(raw) = values.get(&format!("workflow_source:{}", workflow.id)) {
            let restored = (|| -> Result<Workflow> {
                let source: wisp_core::workflow_conversion::WorkflowSource =
                    serde_json::from_str(raw)?;
                source.verify()?;
                workflow.conversion = Some(wisp_dto::WorkflowConversionProvenance {
                    planner_profile_id: None,
                    planner_provider: String::new(),
                    planner_model: String::new(),
                    rationale: String::new(),
                    source_skills: source
                        .skill_name
                        .split(',')
                        .map(|name| name.trim().to_owned())
                        .collect(),
                    source_sha256: source.sha256,
                    files: source.files,
                });
                crate::workflows::checked(&workflow)
            })();
            match restored {
                Ok(restored) => workflow = restored,
                Err(error) => {
                    plan.hold(
                        name,
                        WebViewHold::Refused(format!("Workflow conversion source: {error}")),
                    );
                    continue;
                }
            }
        }
        if ids.contains(workflow.id.as_str()) || !names.insert(workflow.name.to_lowercase()) {
            plan.hold(workflow.name, WebViewHold::NameTaken);
        } else if room == 0 {
            plan.hold(workflow.name, WebViewHold::Full);
        } else {
            room -= 1;
            plan.items.push((workflow.name.clone(), workflow));
        }
    }
    plan
}

/// One of the WebView's quick actions as it keeps it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebViewAction {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon: String,
    /// What it runs on: the passage selected, the only kind there is.
    context: String,
    workflow_template_id: String,
    #[serde(default = "switched_on")]
    enabled: bool,
    #[serde(default)]
    sort_order: i64,
    #[serde(default)]
    builtin: bool,
}

fn switched_on() -> bool {
    true
}

/// The WebView's own quick actions that come after the actions `here`, in
/// its order: each starts its workflow, which must be one of `workflows`.
fn plan_actions(
    raw: Option<&String>,
    here: &[QuickAction],
    workflows: &HashSet<String>,
) -> Planned<QuickAction> {
    let mut plan = Planned::new("quick_actions");
    let mut read = Vec::new();
    for entry in entries(raw) {
        let name = entry_name(&entry);
        match serde_json::from_value::<WebViewAction>(entry) {
            Ok(action) if action.context == "selection" || action.id == BUILT_IN_ACTION => {
                read.push(action)
            }
            _ => plan.hold(name, WebViewHold::Unreadable),
        }
    }
    read.sort_by(|left, right| {
        left.sort_order
            .cmp(&right.sort_order)
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut ids: HashSet<String> = here
        .iter()
        .filter(|action| !action.is_builtin())
        .map(|action| action.id.clone())
        .collect();
    let mut names: HashSet<String> = here
        .iter()
        .filter(|action| !action.is_builtin())
        .map(|action| action.name.trim().to_lowercase())
        .collect();
    let mut room = crate::quick_actions::LIMIT
        .saturating_sub(here.iter().filter(|action| !action.is_builtin()).count());
    for mut action in read {
        let builtin = action.id == BUILT_IN_ACTION;
        if action.builtin && !builtin {
            continue;
        }
        if builtin {
            let canonical = crate::quick_actions::builtin_literature();
            action.workflow_template_id = canonical.workflow;
            action.description = canonical.description;
            action.icon = canonical.icon;
        }
        let name = action.name.trim().to_owned();
        let id = action.id.trim();
        let workflow = action.workflow_template_id.trim();
        let limit = crate::quick_actions::NAME_LIMIT;
        let metadata = crate::quick_actions::metadata(&action.description, &action.icon);
        let why = if let Err(error) = &metadata {
            Some(WebViewHold::Refused(error.to_string()))
        } else if !workflows.contains(workflow) {
            Some(WebViewHold::NoWorkflow)
        } else if name.is_empty() || id.is_empty() {
            Some(WebViewHold::Unreadable)
        } else if name.chars().count() > limit {
            Some(WebViewHold::Refused(format!(
                "A name is at most {limit} characters"
            )))
        } else if ids.contains(id) || !names.insert(name.to_lowercase()) {
            Some(WebViewHold::NameTaken)
        } else if !builtin && room == 0 {
            Some(WebViewHold::Full)
        } else {
            None
        };
        match why {
            Some(why) => plan.hold(name, why),
            None => {
                if !builtin {
                    room -= 1;
                }
                ids.insert(id.to_owned());
                plan.items.push((
                    name.clone(),
                    QuickAction {
                        id: id.to_owned(),
                        name,
                        prompt: String::new(),
                        workflow: workflow.to_owned(),
                        description: metadata.as_ref().unwrap().0.clone(),
                        icon: metadata.as_ref().unwrap().1.clone(),
                        enabled: action.enabled,
                    },
                ));
            }
        }
    }
    plan
}

/// The WebView's favorites, in the order they were saved, each keeping
/// its link to the conversation it was saved from only while that
/// conversation is here in the same project; otherwise the link is
/// dropped and its project's and conversation's names stay as words.
async fn plan_favorites(
    store: &wisp_store::Store,
    records: Vec<LibraryRecord>,
) -> Result<Planned<LibraryRecord>> {
    let mut plan = Planned::new("favorites");
    let mut found: HashMap<String, Option<String>> = HashMap::new();
    for mut record in records {
        if !record.fits() {
            plan.hold(record.title.clone(), WebViewHold::Unreadable);
            continue;
        }
        if !record.source_session_id.is_empty() {
            let session = record.source_session_id.clone();
            let project = match found.get(&session) {
                Some(project) => project.clone(),
                None => {
                    let project = store.live_frame_project_id(&session).await?;
                    found.insert(session, project.clone());
                    project
                }
            };
            if project.as_deref() != Some(record.source_project_id.as_str()) {
                plan.unlinked += 1;
                record.source_project_id.clear();
                record.source_session_id.clear();
            }
        }
        plan.items.push((record.title.clone(), record));
    }
    Ok(plan)
}

/// The ids of the experts the WebView keeps.
fn webview_experts(values: &HashMap<String, String>) -> impl Iterator<Item = String> {
    entries(values.get(WEBVIEW_EXPERTS))
        .into_iter()
        .filter_map(|entry| Some(entry.get("id")?.as_str()?.trim().to_owned()))
        .filter(|id| !id.is_empty())
}

impl Server {
    /// Keep the whole supported media library, separate from chat models.
    /// Assigned entries come first so an unassigned entry cannot initialize
    /// a kind before its actual assignment has been considered.
    async fn webview_media_plan(
        &self,
        values: &HashMap<String, String>,
    ) -> Result<Planned<MediaImport>> {
        let mut plan = Planned::new("media_generation");
        let profiles: Vec<Value> = match values.get(MODELS).map(|raw| serde_json::from_str(raw)) {
            Some(Ok(profiles)) => profiles,
            Some(Err(_)) => {
                plan.hold(String::new(), WebViewHold::Unreadable);
                return Ok(plan);
            }
            None => Vec::new(),
        };
        let imported = self.imported_media_profiles().await?;
        for (kind, setting) in [
            (MediaKind::Image, IMAGE_MODEL),
            (MediaKind::Video, VIDEO_MODEL),
        ] {
            let assigned = values
                .get(setting)
                .filter(|id| !id.trim().is_empty())
                .map(String::as_str);
            let id_of = |entry: &Value| {
                entry
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            if let Some(id) = assigned {
                if !profiles.iter().any(|entry| id_of(entry) == id)
                    && !imported
                        .iter()
                        .any(|(saved_kind, saved_id)| *saved_kind == kind && saved_id == id)
                {
                    plan.hold(id.to_owned(), WebViewHold::Unreadable);
                }
            }
            let mut matching: Vec<_> = profiles
                .iter()
                .filter(|entry| {
                    assigned.is_some_and(|id| id_of(entry) == id)
                        || media_profile_matches(entry, kind)
                })
                .collect();
            matching.sort_by_key(|entry| Some(id_of(entry).as_str()) != assigned);
            let mut seen = HashSet::new();
            for source in matching {
                let id = id_of(source);
                if id.trim().is_empty() || id.chars().any(char::is_control) {
                    plan.hold(media_profile_label(source), WebViewHold::Unreadable);
                    continue;
                }
                if !seen.insert(id.clone()) || imported.contains(&(kind, id.clone())) {
                    continue;
                }
                if profiles.iter().filter(|entry| id_of(entry) == id).count() != 1 {
                    plan.hold(media_profile_label(source), WebViewHold::Unreadable);
                    continue;
                }
                let mut entry = source.clone();
                // Older persisted profiles used null for an inherited route;
                // the cross-client DTO uses an empty string for the same value.
                if entry.get("proxy_url").is_some_and(Value::is_null) {
                    entry["proxy_url"] = Value::String(String::new());
                }
                let Ok(profile) = serde_json::from_value::<wisp_dto::ModelProfile>(entry) else {
                    plan.hold(media_profile_label(source), WebViewHold::Unreadable);
                    continue;
                };
                let name = profile.display_label();
                let provider = if wisp_dto::is_gemini_provider(&profile.provider)
                    && kind == MediaKind::Image
                {
                    "gemini"
                } else if matches!(
                    profile.provider.trim(),
                    "openai"
                        | "openai_compatible"
                        | "openai_responses"
                        | "openai-responses"
                        | "responses"
                ) {
                    "openai"
                } else {
                    plan.hold(
                        name,
                        WebViewHold::Refused("Unsupported media generation protocol".into()),
                    );
                    continue;
                };
                let base = profile.api_url.trim().trim_end_matches('/');
                let suffix = profile.endpoint_suffix.trim().trim_matches('/');
                let defaults = VideoGenerationOptions::default();
                let config = MediaConfiguration {
                    enabled: true,
                    api_url: if suffix.is_empty() {
                        base.into()
                    } else {
                        format!("{base}/{suffix}")
                    },
                    model: profile.model,
                    proxy: profile.proxy_url,
                    image: ImageGenerationOptions {
                        provider: provider.into(),
                        user_agent: profile.user_agent.clone(),
                        send_user_agent: profile.send_user_agent,
                        send_session_id: profile.send_session_id,
                        session_header_name: profile.session_header_name.clone(),
                        size: profile.image_size,
                        quality: profile.image_quality,
                        aspect_ratio: profile.image_aspect_ratio,
                        resolution: profile.image_resolution,
                    },
                    video: VideoGenerationOptions {
                        user_agent: profile.user_agent,
                        send_user_agent: profile.send_user_agent,
                        send_session_id: profile.send_session_id,
                        session_header_name: profile.session_header_name,
                        duration_secs: profile
                            .video_duration_secs
                            .unwrap_or(defaults.duration_secs),
                        aspect_ratio: profile.video_aspect_ratio.unwrap_or(defaults.aspect_ratio),
                        resolution: profile.video_resolution.unwrap_or(defaults.resolution),
                    },
                };
                let config = match crate::media_generation::checked(kind, config) {
                    Ok(config) => config,
                    Err(error) => {
                        plan.hold(name, WebViewHold::Refused(error.to_string()));
                        continue;
                    }
                };
                let key = self
                    .0
                    .secrets
                    .get(&webview_key(&id))
                    .map(|key| key.trim().to_owned())
                    .filter(|key| !key.is_empty() && !key.chars().any(char::is_control));
                if key.is_none() {
                    plan.without_secret.push(name.clone());
                }
                plan.items.push((
                    name.clone(),
                    MediaImport {
                        kind,
                        assigned: Some(id.as_str()) == assigned,
                        source_id: id,
                        label: name,
                        config,
                        api_key: key,
                    },
                ));
            }
        }
        Ok(plan)
    }

    /// The ids of the experts here, the built-in one among them.
    async fn expert_ids(&self) -> HashSet<String> {
        crate::experts::list(&self.0.store)
            .await
            .into_iter()
            .map(|expert| expert.id)
            .collect()
    }

    /// The WebView's favorites in its library at `library`, as they would
    /// come; `None` when it has none, or while this desktop has some.
    async fn favorites_plan(&self, library: &Path) -> Result<Option<Planned<LibraryRecord>>> {
        if !library.is_file() || !self.library().await?.is_empty().await? {
            return Ok(None);
        }
        let Ok(records) = wisp_store::LibraryStore::read_records(library).await else {
            let mut plan = Planned::new("favorites");
            plan.hold(String::new(), WebViewHold::Unreadable);
            return Ok(Some(plan));
        };
        if records.is_empty() {
            return Ok(None);
        }
        plan_favorites(&self.0.store, records).await.map(Some)
    }

    /// The WebView's lists that can come now, with what of each would
    /// come: media profiles merge by identity; other lists require no native
    /// entries. `settings` are
    /// the groups of settings that can come, as experts a workflow needs
    /// may come with theirs; the library is its favorites.
    async fn webview_lists(
        &self,
        values: &HashMap<String, String>,
        settings: &[String],
        profiles: &HashSet<String>,
        library: &Path,
    ) -> Result<Vec<WebViewGroup>> {
        let store = &self.0.store;
        let secrets = self.0.secrets.as_ref();
        let mut groups = Vec::new();
        if crate::mcp::load(store).await.is_empty() {
            let plan = plan_servers(values.get(WEBVIEW_MCP), secrets);
            if !plan.is_empty() {
                groups.push(plan.shown());
            }
        }
        if store
            .get_setting(crate::decision_model::SETTINGS_KEY)
            .await?
            .is_none()
        {
            if let Some(plan) = plan_decision(values.get(WEBVIEW_DECISION), secrets) {
                groups.push(plan.shown());
            }
        }
        let media = self.webview_media_plan(values).await?;
        if !media.is_empty() {
            groups.push(media.shown());
        }
        let here = crate::workflows::list(store).await;
        let mut workflows: HashSet<String> =
            here.iter().map(|workflow| workflow.id.clone()).collect();
        if store.get_setting(crate::workflows::KEY).await?.is_none() {
            let mut experts = self.expert_ids().await;
            if settings.iter().any(|group| group == "experts") {
                experts.extend(webview_experts(values));
            }
            let mut acp_agents: HashSet<String> = crate::acp_agents::list(store)
                .await
                .into_iter()
                .map(|agent| agent.id)
                .collect();
            if settings.iter().any(|group| group == "acp_agents") {
                let agents: Vec<crate::acp_agents::AcpAgent> = values
                    .get("acp_agent_profiles")
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or_default();
                acp_agents.extend(agents.into_iter().map(|agent| agent.id));
            }
            let plan = plan_workflows(
                values.get(WEBVIEW_WORKFLOWS),
                values,
                &here,
                &experts,
                profiles,
                &acp_agents,
            );
            workflows.extend(plan.items.iter().map(|(_, workflow)| workflow.id.clone()));
            if !plan.is_empty() {
                groups.push(plan.shown());
            }
        }
        if store
            .get_setting(crate::quick_actions::KEY)
            .await?
            .is_none()
        {
            let here = crate::quick_actions::list(store).await;
            let plan = plan_actions(values.get(WEBVIEW_ACTIONS), &here, &workflows);
            if !plan.is_empty() {
                groups.push(plan.shown());
            }
        }
        if let Some(plan) = self.favorites_plan(library).await? {
            groups.push(plan.shown());
        }
        Ok(groups)
    }

    /// Brings the chosen lists over, each only while this desktop has
    /// none of it, after the settings so that the experts a workflow needs
    /// are here, and workflows before the quick actions that start them.
    /// Secrets go from the WebView's keychain entries to this desktop's;
    /// one the keychain does not give is entered again here.
    async fn bring_lists(
        &self,
        values: &HashMap<String, String>,
        chosen: &[String],
        library: &Path,
    ) -> Result<Vec<WebViewGroup>> {
        let store = &self.0.store;
        let secrets = self.0.secrets.as_ref();
        let picked = |group: &str| chosen.iter().any(|chosen| chosen == group);
        let mut done = Vec::new();
        // The settings import must not race the native MCP editor or sign-out.
        let access = self.0.mcp_access.write().await;
        if picked("mcp_servers") && crate::mcp::load(store).await.is_empty() {
            let plan = plan_servers(values.get(WEBVIEW_MCP), secrets);
            if !plan.is_empty() {
                let mut shown = plan.shown();
                shown.without_secret.clear();
                let mut servers = Vec::with_capacity(plan.items.len());
                if !plan.items.is_empty() {
                    let key_id = self.key_id().await?;
                    for (_, planned) in plan.items {
                        let mut missing = !planned.missing.is_empty();
                        if planned.server.oauth {
                            let raw = planned
                                .oauth_credential
                                .as_ref()
                                .map(serde_json::to_string)
                                .transpose()?
                                .unwrap_or_default();
                            let key = self.mcp_oauth_secret(&planned.server.id).await?;
                            // Never leave a credential from a deleted connection
                            // behind when the source has no usable sign-in.
                            if raw.is_empty() {
                                secrets.set(&key, "")?;
                            } else {
                                missing |= secrets.set(&key, &raw).is_err();
                            }
                        }
                        if !planned.values.is_empty() {
                            let (env, headers) = match planned.server.transport {
                                McpTransport::Stdio { .. } => (planned.values, BTreeMap::new()),
                                McpTransport::Http { .. } => (BTreeMap::new(), planned.values),
                            };
                            let extra =
                                serde_json::json!({"env": env, "headers": headers}).to_string();
                            let secret = Server::mcp_extra_secret(&key_id, &planned.server.id);
                            // Not kept, so entered again here.
                            missing |= secrets.set(&secret, &extra).is_err();
                        }
                        if missing {
                            shown.without_secret.push(planned.server.name.clone());
                        }
                        servers.push(planned.server);
                    }
                    crate::mcp::save(store, &servers).await?;
                }
                done.push(shown);
            }
        }
        drop(access);
        if picked("decision_model")
            && store
                .get_setting(crate::decision_model::SETTINGS_KEY)
                .await?
                .is_none()
        {
            if let Some(plan) = plan_decision(values.get(WEBVIEW_DECISION), secrets) {
                let mut shown = plan.shown();
                for (name, (settings, keys)) in plan.items {
                    let needs = settings.enabled
                        && DecisionPreset::find(&settings.preset)
                            .is_some_and(|preset| preset.key_required);
                    let preset = settings.preset.clone();
                    let key_id = self.key_id().await?;
                    let kept =
                        crate::decision_model::adopt(store, secrets, &key_id, settings, &keys)
                            .await?;
                    shown.without_secret.clear();
                    if needs && !kept.contains(&preset) {
                        shown.without_secret.push(name);
                    }
                }
                done.push(shown);
            }
        }
        if picked("media_generation") {
            let plan = self.webview_media_plan(values).await?;
            if !plan.is_empty() {
                let mut shown = plan.shown();
                shown.items.clear();
                shown.without_secret.clear();
                for (name, import) in plan.items {
                    match self.adopt_media_profile(import).await {
                        Ok(Some(profile)) => {
                            if !profile.has_api_key {
                                shown.without_secret.push(name.clone());
                            }
                            shown.items.push(name);
                        }
                        Ok(None) => {} // Already imported, possibly since preview.
                        Err(error) => shown
                            .held
                            .push((name, WebViewHold::Refused(error.to_string()))),
                    }
                }
                done.push(shown);
            }
        }
        if picked("workflows") && store.get_setting(crate::workflows::KEY).await?.is_none() {
            let mut here = crate::workflows::list(store).await;
            let experts = self.expert_ids().await;
            let profiles = self
                .model_settings()
                .await?
                .profiles
                .into_iter()
                .map(|p| p.id)
                .collect();
            let acp_agents = crate::acp_agents::list(store)
                .await
                .into_iter()
                .map(|agent| agent.id)
                .collect();
            let plan = plan_workflows(
                values.get(WEBVIEW_WORKFLOWS),
                values,
                &here,
                &experts,
                &profiles,
                &acp_agents,
            );
            if !plan.is_empty() {
                let shown = plan.shown();
                if !plan.items.is_empty() {
                    here.extend(plan.items.into_iter().map(|(_, workflow)| workflow));
                    crate::workflows::save(store, &here).await?;
                }
                done.push(shown);
            }
        }
        let _quick_actions_write = self.0.quick_action_write.lock().await;
        if picked("quick_actions")
            && store
                .get_setting(crate::quick_actions::KEY)
                .await?
                .is_none()
        {
            let workflows: HashSet<String> = crate::workflows::list(store)
                .await
                .into_iter()
                .map(|workflow| workflow.id)
                .collect();
            let mut here = crate::quick_actions::list(store).await;
            let plan = plan_actions(values.get(WEBVIEW_ACTIONS), &here, &workflows);
            if !plan.is_empty() {
                let shown = plan.shown();
                if !plan.items.is_empty() {
                    if plan.items.iter().any(|(_, action)| action.is_builtin()) {
                        here.retain(|action| !action.is_builtin());
                    }
                    here.extend(plan.items.into_iter().map(|(_, action)| action));
                    crate::quick_actions::save(store, &here).await?;
                }
                done.push(shown);
            }
        }
        drop(_quick_actions_write);
        if picked("favorites") {
            if let Some(plan) = self.favorites_plan(library).await? {
                let mut shown = plan.shown();
                let records: Vec<LibraryRecord> =
                    plan.items.into_iter().map(|(_, record)| record).collect();
                let added: HashSet<String> = self
                    .library()
                    .await?
                    .adopt(&records)
                    .await?
                    .into_iter()
                    .collect();
                shown.items = records
                    .iter()
                    .filter(|record| added.contains(&record.id))
                    .map(|record| record.title.clone())
                    .collect();
                done.push(shown);
            }
        }
        Ok(done)
    }
}

impl Server {
    /// The WebView desktop's projects and settings in its database at
    /// `database`, read from a copy of it so nothing is written beside it:
    /// each project marked when it is already here, the groups of settings
    /// this desktop has not made, and its lists this desktop has none of,
    /// from its database and the favorites library beside it.
    pub async fn webview_data(&self, database: &Path) -> Result<WebViewData> {
        let snapshot = WebViewSnapshot::take(&self.0.config.data, database).await?;
        let pool = open_copy(&snapshot.database()).await?;
        let read = async {
            anyhow::Ok((
                projects(&pool).await?,
                setting_values(&pool).await?,
                webview_profiles(&pool).await?,
            ))
        }
        .await;
        pool.close().await;
        let (mut projects, values, (profiles, active)) = read?;
        for project in &mut projects {
            project.here = self.0.store.get_project(&project.id).await?.is_some();
        }
        let here: HashSet<String> = self
            .model_settings()
            .await?
            .profiles
            .into_iter()
            .map(|profile| profile.id)
            .collect();
        let mut available_profiles = here.clone();
        available_profiles.extend(profiles.iter().map(|profile| profile.id.clone()));
        let models = profiles
            .into_iter()
            .map(|profile| WebViewModel {
                has_key: match crate::subscriptions::Subscription::of_provider(&profile.provider) {
                    Some(subscription) => {
                        crate::subscriptions::load(self.0.secrets.as_ref(), subscription).is_some()
                    }
                    None => self.0.secrets.get(&webview_key(&profile.id)).is_some(),
                },
                active: profile.id == active,
                here: here.contains(&profile.id),
                name: match profile.label.trim() {
                    "" => profile.model.trim().to_owned(),
                    label => label.to_owned(),
                },
                model: profile.model.trim().to_owned(),
                provider: profile.provider.trim().to_owned(),
                id: profile.id,
            })
            .collect();
        let settings = offered(&self.0.store, &values).await?;
        let groups = self
            .webview_lists(&values, &settings, &available_profiles, &snapshot.library())
            .await?;
        drop(snapshot);
        Ok(WebViewData {
            projects,
            models,
            settings,
            groups,
        })
    }

    /// What copying the WebView projects `choices` to their new folders
    /// would do: for each, whether its destination is refused and why, and
    /// the files and bytes to copy; for each volume the copies go to, what
    /// they need and what is free. `found` is the WebView's projects as
    /// [`Self::webview_data`] listed them, from its database at `database`.
    /// Nothing is written.
    pub async fn plan_webview_import(
        &self,
        database: &Path,
        found: &[WebViewProject],
        choices: &[WebViewChoice],
    ) -> Result<WebViewPlan> {
        self.plan_webview_import_with(database, found, choices, &CopyHooks::default())
            .await
    }

    pub(crate) async fn plan_webview_import_with(
        &self,
        database: &Path,
        found: &[WebViewProject],
        choices: &[WebViewChoice],
        hooks: &CopyHooks,
    ) -> Result<WebViewPlan> {
        let (candidates, guards, registered) =
            candidates(&self.0.store, database, found, choices).await?;
        let data = self.0.config.data.clone();
        let probe = hooks.probe.clone();
        Ok(tokio::task::spawn_blocking(move || {
            crate::webview_copy::plan(candidates, &guards, &data, &registered, probe.as_ref())
        })
        .await?)
    }

    /// Stops the WebView import under way after the file it is copying:
    /// what it copied of the project at hand is removed.
    pub fn cancel_webview_import(&self) {
        self.0.webview_cancel.store(true, Ordering::Relaxed);
    }

    /// Whether to offer, once, to bring the WebView desktop's data over:
    /// the offer was not made before and no project of the user's own is
    /// here, only the built-in one.
    pub async fn webview_import_offer(&self) -> Result<bool> {
        if self.0.store.get_setting(IMPORT_OFFERED).await?.is_some() {
            return Ok(false);
        }
        Ok(!self
            .0
            .store
            .list_projects()
            .await?
            .into_iter()
            .any(|(id, ..)| {
                id != crate::PROJECT && !id.starts_with("assistant:") && !id.starts_with("scratch:")
            }))
    }

    /// Remembers that the first-launch offer was made and put away, so it
    /// is not made again; the home page and the palette still offer it.
    pub async fn mark_webview_import_offered(&self) -> Result<()> {
        self.0.store.set_setting(IMPORT_OFFERED, "1").await
    }

    /// Brings the WebView desktop's projects `choices` (each copied into the
    /// new folder chosen for it), groups `settings` (of [`SETTING_GROUPS`]
    /// and of [`LIST_GROUPS`]) and saved models `models` over from its
    /// database at `database`. Nothing of the WebView is written: not its
    /// database, nor the favorites library beside it, nor any project's
    /// folder. A project is refused when its destination is (see
    /// [`Self::plan_webview_import`]); one that fails or is cancelled while
    /// being copied leaves nothing behind, and the ones finished before it
    /// stay. A group comes only while none of it is here; a model comes
    /// with its key unless one with its id is here. The reply says how each
    /// project went, one that fails not stopping the rest, which groups and
    /// models came, and of each list what came and what stayed.
    pub async fn import_webview(
        &self,
        database: &Path,
        choices: &[WebViewChoice],
        settings: &[String],
        models: &[String],
    ) -> Result<WebViewOutcome> {
        self.import_webview_with(database, choices, settings, models, &CopyHooks::default())
            .await
    }

    pub(crate) async fn import_webview_with(
        &self,
        database: &Path,
        choices: &[WebViewChoice],
        settings: &[String],
        models: &[String],
        hooks: &CopyHooks,
    ) -> Result<WebViewOutcome> {
        if !models.is_empty() {
            self.editable_models()?;
        }
        // Exclusive, as any import is: no turn starts meanwhile.
        let _admission = self.0.admission.write().await;
        ensure!(
            !self.0.shutting_down.load(Ordering::Relaxed),
            "Host is shutting down"
        );
        self.0.webview_cancel.store(false, Ordering::Relaxed);
        let snapshot = WebViewSnapshot::take(&self.0.config.data, database).await?;
        let (done, cancelled, values, (profiles, active)) = if choices.is_empty() {
            let pool = open_copy(&snapshot.database()).await?;
            let lists = async {
                anyhow::Ok((setting_values(&pool).await?, webview_profiles(&pool).await?))
            }
            .await;
            pool.close().await;
            let (values, profiles) = lists?;
            (Vec::new(), false, values, profiles)
        } else {
            self.0.archive.clear();
            let copied = self
                .copy_webview_projects(&snapshot, database, choices, hooks)
                .await;
            self.0.archive.clear();
            copied?
        };
        if cancelled {
            return Ok(WebViewOutcome {
                projects: done,
                cancelled,
                ..Default::default()
            });
        }

        let offered = offered(&self.0.store, &values).await?;
        let mut brought = Vec::new();
        for (group, keys) in SETTING_GROUPS {
            if !settings.iter().any(|chosen| chosen == group) || !offered.iter().any(|g| g == group)
            {
                continue;
            }
            if matches!(
                *group,
                "appearance"
                    | "send_key"
                    | "selection_popup"
                    | "notifications"
                    | "resume_project"
                    | "language"
                    | "pet"
            ) {
                let imported: Vec<_> = keys
                    .iter()
                    .filter_map(|key| values.get(*key).map(|value| (*key, value.as_str())))
                    .collect();
                if self.0.store.import_global_settings(keys, &imported).await? {
                    brought.push((*group).to_owned());
                }
                continue;
            }
            if *group == "network" {
                let network = crate::network::imported(
                    values.get("network_settings").map(String::as_str),
                    values.get("proxy_url").map(String::as_str),
                )?;
                self.save_network_while_admitted(network).await?;
            } else {
                for key in *keys {
                    if let Some(value) = values.get(*key) {
                        self.0.store.set_setting(key, value).await?;
                    }
                }
            }
            brought.push((*group).to_owned());
        }
        let chosen: Vec<_> = profiles
            .iter()
            .filter(|profile| models.contains(&profile.id))
            .map(|profile| {
                // A subscription runs on its sign-in, which both share.
                let key = crate::subscriptions::Subscription::of_provider(&profile.provider)
                    .is_none()
                    .then(|| self.0.secrets.get(&webview_key(&profile.id)))
                    .flatten();
                (
                    profile.id.clone(),
                    profile.label.clone(),
                    profile.fields(),
                    key,
                )
            })
            .collect();
        let models = if chosen.is_empty() {
            Vec::new()
        } else {
            self.adopt_model_profiles(chosen, Some(active.as_str()))
                .await?
        };
        let groups = self
            .bring_lists(&values, settings, &snapshot.library())
            .await?;
        drop(snapshot);
        Ok(WebViewOutcome {
            projects: done,
            models,
            settings: brought,
            groups,
            cancelled,
        })
    }

    /// Copies each chosen project from the WebView into its new folder and
    /// registers it here, from the copy of its database in `snapshot`.
    async fn copy_webview_projects(
        &self,
        snapshot: &WebViewSnapshot,
        database: &Path,
        choices: &[WebViewChoice],
        hooks: &CopyHooks,
    ) -> Result<(
        Vec<WebViewImport>,
        bool,
        HashMap<String, String>,
        (Vec<WebViewProfile>, String),
    )> {
        let store = &self.0.store;
        let data = &self.0.config.data;
        let copy = snapshot.database();
        // The copy forgets where projects keep their own databases, so
        // nothing read from it reaches into their folders.
        let pool = open_copy(&copy).await?;
        let listed = async {
            let found = projects(&pool).await?;
            if has_table(&pool, "project_locations").await? {
                sqlx::query("DELETE FROM project_locations")
                    .execute(&pool)
                    .await?;
            }
            anyhow::Ok((
                found,
                setting_values(&pool).await?,
                webview_profiles(&pool).await?,
            ))
        }
        .await;
        let (found, values, (profiles, active)) = match listed {
            Ok(listed) => listed,
            Err(error) => {
                pool.close().await;
                return Err(error);
            }
        };
        let records = match wisp_store::Store::open_snapshot(&copy).await {
            Ok(records) => records,
            Err(error) => {
                pool.close().await;
                return Err(error.context("Cannot read the copy of the WebView's database"));
            }
        };

        let done = async {
            let (candidates, guards, registered) =
                candidates(store, database, &found, choices).await?;
            let (host_data, probe) = (data.clone(), hooks.probe.clone());
            let plan = tokio::task::spawn_blocking(move || {
                crate::webview_copy::plan(
                    candidates,
                    &guards,
                    &host_data,
                    &registered,
                    probe.as_ref(),
                )
            })
            .await?;
            let accepted = plan.projects.iter().filter(|row| row.refused.is_none());
            let mut run = CopyRun {
                cancel: self.0.webview_cancel.clone(),
                reporter: Some(self.0.archive.clone()),
                before_file: hooks.before_file.clone(),
                total_files: accepted.clone().map(|row| row.files).sum(),
                total_bytes: accepted.map(|row| row.bytes).sum(),
                files: 0,
                bytes: 0,
            };
            let mut done = Vec::with_capacity(plan.projects.len());
            let mut cancelled = false;
            for (row, choice) in plan.projects.into_iter().zip(choices) {
                let Some(project) = found.iter().find(|project| project.id == row.id) else {
                    done.push(WebViewImport {
                        id: choice.id.clone(),
                        name: String::new(),
                        error: Some(WebViewRefusal::NoSuchProject.message()),
                        refused: Some(WebViewRefusal::NoSuchProject),
                        destination: None,
                        skipped: Vec::new(),
                    });
                    continue;
                };
                if let Some(refused) = row.refused {
                    done.push(WebViewImport::failed(project, refused));
                    continue;
                }
                if cancelled {
                    done.push(WebViewImport::failed(project, WebViewRefusal::Cancelled));
                    continue;
                }
                let Ok(source) = dunce::canonicalize(&row.source) else {
                    done.push(WebViewImport::failed(
                        project,
                        WebViewRefusal::FolderMissing,
                    ));
                    continue;
                };
                let copied = {
                    let (spelled, destination, label) = (
                        row.source.clone(),
                        row.destination.clone(),
                        project.name.clone(),
                    );
                    let mut moved = run;
                    let (moved, result) = tokio::task::spawn_blocking(move || {
                        let placed = match Placed::make(&destination) {
                            Ok(placed) => placed,
                            Err(error) => return (moved, Err((CopyStop::Failed(error), None))),
                        };
                        let copied =
                            copy_project(&source, &spelled, &destination, &label, &mut moved);
                        match copied {
                            Ok(skipped) => (moved, Ok((placed, skipped))),
                            Err(stop) => (moved, Err((stop, Some(placed)))),
                        }
                    })
                    .await?;
                    run = moved;
                    result
                };
                let (placed, skipped) = match copied {
                    Ok(copied) => copied,
                    Err((stop, placed)) => {
                        if let Some(placed) = placed {
                            tokio::task::spawn_blocking(move || placed.remove()).await?;
                        }
                        done.push(match stop {
                            CopyStop::Cancelled => {
                                cancelled = true;
                                WebViewImport::failed(project, WebViewRefusal::Cancelled)
                            }
                            CopyStop::Failed(error) => {
                                WebViewImport::error(project, format!("{error:#}"))
                            }
                        });
                        continue;
                    }
                };
                self.0.archive.report(
                    "registering",
                    run.files,
                    Some(run.total_files),
                    run.bytes,
                    Some(run.total_bytes),
                    None,
                );
                let destination =
                    dunce::canonicalize(&placed.root).unwrap_or_else(|_| placed.root.clone());
                let registered = register(
                    store,
                    &records,
                    &pool,
                    data,
                    &snapshot.dir,
                    project,
                    &destination,
                )
                .await;
                match registered {
                    Ok(()) => done.push(WebViewImport {
                        id: project.id.clone(),
                        name: project.name.clone(),
                        error: None,
                        refused: None,
                        destination: Some(destination),
                        skipped,
                    }),
                    Err(error) => {
                        // Nothing half-registered is left: the project goes,
                        // then its copied folder.
                        if store.get_project(&project.id).await?.is_some() {
                            let _ = store.delete_project(&project.id).await;
                        }
                        tokio::task::spawn_blocking(move || placed.remove()).await?;
                        done.push(WebViewImport::error(project, format!("{error:#}")));
                    }
                }
            }
            anyhow::Ok((done, cancelled))
        }
        .await;
        pool.close().await;
        records.close_snapshot().await;
        let (done, cancelled) = done?;
        Ok((done, cancelled, values, (profiles, active)))
    }
}

/// The projects of `choices` as [`crate::webview_copy::plan`] checks them,
/// each refused already when it is not in `found`, is here, or its folder
/// is gone; the folders no destination may touch (every WebView project's
/// folder and the WebView's data folder); and the roots of projects here.
async fn candidates(
    store: &wisp_store::Store,
    database: &Path,
    found: &[WebViewProject],
    choices: &[WebViewChoice],
) -> Result<(Vec<Candidate>, Vec<PathBuf>, Vec<PathBuf>)> {
    let mut candidates = Vec::with_capacity(choices.len());
    for choice in choices {
        let project = found.iter().find(|project| project.id == choice.id);
        let refused = match project {
            None => Some(WebViewRefusal::NoSuchProject),
            Some(_) if store.get_project(&choice.id).await?.is_some() => {
                Some(WebViewRefusal::AlreadyHere)
            }
            Some(project) if project.folder.is_empty() || !Path::new(&project.folder).is_dir() => {
                Some(WebViewRefusal::FolderMissing)
            }
            Some(_) => None,
        };
        candidates.push(Candidate {
            id: choice.id.clone(),
            source: project
                .map(|p| PathBuf::from(&p.folder))
                .unwrap_or_default(),
            destination: choice.destination.clone(),
            refused,
        });
    }
    let mut guards: Vec<PathBuf> = found
        .iter()
        .filter(|project| !project.folder.is_empty())
        .map(|project| PathBuf::from(&project.folder))
        .collect();
    if let Some(folder) = database.parent() {
        guards.push(folder.to_path_buf());
    }
    let registered = store
        .list_projects()
        .await?
        .into_iter()
        .map(|(_, _, root, ..)| PathBuf::from(root))
        .collect();
    Ok((candidates, guards, registered))
}

#[cfg(test)]
mod workflow_activity_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn language_import_maps_only_explicit_supported_legacy_locales() {
        for value in [
            None,
            Some(""),
            Some("  "),
            Some("fr"),
            Some("system"),
            Some("english"),
            Some("zh-not-a-locale"),
        ] {
            assert_eq!(native_language(value), None);
        }
        assert_eq!(native_language(Some("en")), Some("en"));
        for value in ["zh", "zh-CN", "zh-TW", " zh "] {
            assert_eq!(native_language(Some(value)), Some("zh"));
        }
    }

    #[test]
    fn notification_import_maps_independent_switches_and_known_cross_platform_sounds() {
        for tone in ["Notification.Mail", "Ping", "bell", ""] {
            let values = HashMap::from([
                ("notifications_enabled".into(), "false".into()),
                ("notification_sound_enabled".into(), "true".into()),
                ("notification_sound".into(), tone.into()),
            ]);
            let mapped: HashMap<_, _> = native_notifications(&values).into_iter().collect();
            assert_eq!(mapped[NATIVE_NOTIFICATIONS[0]], "false");
            assert_eq!(mapped[NATIVE_NOTIFICATIONS[1]], "true");
            assert_eq!(mapped[NATIVE_NOTIFICATIONS[2]], tone);
        }
    }

    #[test]
    fn notification_import_does_not_invent_defaults_or_import_paths_and_bad_values() {
        assert!(native_notifications(&HashMap::new()).is_empty());
        let mut values = HashMap::from([
            ("notifications_enabled".into(), "1".into()),
            ("notification_sound_enabled".into(), "maybe".into()),
            ("notification_sound".into(), "C:/secret.wav".into()),
        ]);
        assert!(native_notifications(&values).is_empty());
        values.insert("notification_sound_enabled".into(), " false ".into());
        assert_eq!(
            native_notifications(&values),
            [(NATIVE_NOTIFICATIONS[1], "false".into())]
        );
    }

    #[test]
    fn native_appearance_import_maps_only_supported_explicit_fields() {
        let raw = json!({"theme":" DARK ","light_palette":"github","dark_palette":"gruvbox",
            "ui_font_size":0,"code_font_size":30,"ui_font_family":"思源黑体","code_font_family":"JetBrains Mono",
            "send_with_modifier":true,"selection_popup_enabled":false,"custom_css":"body{color:red}"}).to_string();
        let mapped: HashMap<_, _> = native_appearance(Some(&raw)).into_iter().collect();
        assert_eq!(mapped.len(), 9);
        assert_eq!(mapped[NATIVE_APPEARANCE[0]], "dark");
        assert_eq!(mapped[NATIVE_APPEARANCE[1]], "github");
        assert_eq!(mapped[NATIVE_APPEARANCE[2]], "gruvbox");
        assert_eq!(mapped[NATIVE_APPEARANCE[3]], "px:0");
        assert_eq!(mapped[NATIVE_APPEARANCE[4]], "30");
        assert_eq!(mapped[NATIVE_APPEARANCE[5]], "思源黑体");
        assert_eq!(mapped[NATIVE_APPEARANCE[6]], "JetBrains Mono");
        assert_eq!(mapped[SEND_KEY], "modifier_enter");
        assert_eq!(mapped[SELECTION_POPUP], "false");
    }

    #[test]
    fn native_appearance_import_skips_invalid_fields_without_inventing_defaults() {
        for raw in [None, Some("broken"), Some("[]"), Some("{}"), Some("null")] {
            assert!(native_appearance(raw).is_empty());
        }
        let raw = json!({"theme":"unknown", "light_palette":"gruvbox", "dark_palette":"paper",
            "ui_font_size":31, "code_font_size":-1, "ui_font_family":"bad\nfont", "code_font_family":"x".repeat(101),
            "send_with_modifier":"true", "selection_popup_enabled":0}).to_string();
        assert!(native_appearance(Some(&raw)).is_empty());
        let raw = json!({"theme":"light", "ui_font_size":"14", "code_font_size":12.5, "send_with_modifier":false, "ui_font_family":""}).to_string();
        let mapped: HashMap<_, _> = native_appearance(Some(&raw)).into_iter().collect();
        assert_eq!(mapped.len(), 3);
        assert_eq!(mapped[SEND_KEY], "enter");
        assert_eq!(mapped[NATIVE_APPEARANCE[5]], "");
        assert!(!mapped.contains_key(NATIVE_APPEARANCE[3]));
    }

    #[test]
    fn builtin_literature_import_keeps_user_fields_and_pins_the_selection_action() {
        let raw = json!([
            {"id":"custom", "name":"Custom", "context":"selection", "workflow_template_id":"literature_evidence_review", "sort_order":0},
            {"id":"literature_research", "name":"我的综述", "context":"forged", "workflow_template_id":"forged", "icon":"../forged", "description":"forged", "builtin":false, "enabled":false, "sort_order":1},
            {"id":"literature_research", "name":"Duplicate", "context":"selection", "workflow_template_id":"literature_evidence_review", "sort_order":2}
        ]).to_string();
        let workflows = HashSet::from(["literature_evidence_review".to_string()]);
        let here = vec![crate::quick_actions::builtin_literature()];
        let plan = plan_actions(Some(&raw), &here, &workflows);
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items[0].1.id, "custom");
        assert!(plan.items[0].1.starts_workflow());
        let builtin = &plan.items[1].1;
        assert_eq!(builtin.name, "我的综述");
        assert!(!builtin.enabled);
        assert!(!builtin.starts_workflow());
        let canonical = crate::quick_actions::builtin_literature();
        assert_eq!(builtin.workflow, canonical.workflow);
        assert_eq!(builtin.icon, canonical.icon);
        assert_eq!(builtin.description, canonical.description);
        assert_eq!(plan.held.len(), 1);
    }

    #[test]
    fn quick_metadata_import_keeps_disabled_actions_descriptions_icons_and_order() {
        let entry = |id: &str, order: i64, enabled: bool| {
            json!({
                "id": id, "name": id, "description": " 中文说明 ", "icon": "sparkles",
                "context": "selection", "workflow_template_id": "w", "enabled": enabled, "sort_order": order
            })
        };
        let raw = serde_json::to_string(&vec![
            entry("last", i64::MAX, true),
            entry("first", i64::MIN, false),
        ])
        .unwrap();
        let plan = plan_actions(Some(&raw), &[], &HashSet::from(["w".into()]));
        assert!(plan.shown().held.is_empty());
        let actions: Vec<_> = plan.items.into_iter().map(|(_, a)| a).collect();
        assert_eq!(
            actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["first", "last"]
        );
        assert!(!actions[0].enabled);
        assert!(actions[1].enabled);
        assert_eq!(actions[0].description, "中文说明");
        assert_eq!(actions[0].icon, "sparkles");
        assert_eq!(actions[0].workflow, "w");
        assert!(actions[0].prompt.is_empty());
        let mut edited = actions.clone();
        edited[0].description = "native edit".into();
        let repeated = plan_actions(Some(&raw), &edited, &HashSet::from(["w".into()]));
        assert!(repeated.items.is_empty());
        assert_eq!(edited[0].description, "native edit");

        for (field, invalid) in [
            ("description", json!(false)),
            ("description", json!("文".repeat(4001))),
            ("icon", json!("../search")),
            ("icon", json!({"html": "<svg>"})),
        ] {
            let mut changed = entry("invalid", 0, true);
            changed[field] = invalid;
            let raw = serde_json::to_string(&vec![changed]).unwrap();
            let held = plan_actions(Some(&raw), &[], &HashSet::from(["w".into()]));
            assert!(held.items.is_empty());
            assert_eq!(held.shown().held.len(), 1);
        }
        let old = r#"[{"id":"old","name":"Old","context":"selection","workflow_template_id":"w"}]"#
            .to_owned();
        let old = plan_actions(Some(&old), &[], &HashSet::from(["w".into()]));
        assert!(old.items[0].1.enabled);
        assert!(old.items[0].1.description.is_empty());
    }

    #[test]
    fn local_method_search_import_keeps_its_input_after_topological_ordering() {
        let source = json!({"id":"search-template", "name":"Search", "proposal":{
        "goal":"Find a method", "approval_policy":"review_all", "tasks":[
            {"id":"search", "instruction":"Search", "task_kind":"run_activity", "depends_on":["prepare"],
             "run_activity":{"activity":"method_search", "context_id":"local", "input_task_id":"prepare",
                "spec_output_pointer":"method_search_spec_artifact_version_id", "max_candidates":3,
                "max_wall_seconds":600, "max_evaluator_seconds":30, "max_cost_microunits":123456}},
            {"id":"prepare", "instruction":"Prepare the contract", "capabilities":["code_run"],
             "output_schema":{"type":"object", "properties":{"method_search_spec_artifact_version_id":{"type":"string"}},
                "required":["method_search_spec_artifact_version_id"]}}
        ]}});
        let convert = |value| {
            workflow_of(
                serde_json::from_value(value).unwrap(),
                &HashSet::new(),
                &HashSet::new(),
                &HashSet::new(),
            )
        };
        let imported = convert(source.clone()).unwrap();
        assert_eq!(imported.tasks[0].title, "Prepare");
        assert_eq!(imported.tasks[1].after, [0]);
        assert_eq!(
            imported.tasks[1].method_search.as_ref().unwrap().input_task,
            0
        );
        assert_eq!(
            imported.batch()["tasks"][1]["run_activity"],
            source["proposal"]["tasks"][0]["run_activity"]
        );
        for (field, value) in [
            ("activity", json!("unknown")),
            ("context_id", json!("ssh:lab")),
            ("input_task_id", json!("absent")),
            ("spec_output_pointer", json!("other")),
            ("max_candidates", json!(51)),
            ("max_cost_microunits", json!(0)),
            ("unknown_field", json!(true)),
        ] {
            let mut bad = source.clone();
            bad["proposal"]["tasks"][0]["run_activity"][field] = value;
            assert!(convert(bad).is_err(), "{field}");
        }
        let mut mixed = source.clone();
        mixed["proposal"]["tasks"][0]["capabilities"] = json!(["code_run"]);
        assert!(convert(mixed).is_err());
        let mut missing_contract = source;
        missing_contract["proposal"]["tasks"][1]["output_schema"] = json!({});
        assert!(convert(missing_contract).is_err());
    }
}
