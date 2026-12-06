mod acp_agents;
pub mod acp_bridge;
mod acp_capabilities;
mod acp_questions;
mod acp_task;
mod acp_turn;
mod approvals;
mod aside;
mod assistant;
mod background_runs;
mod branch_merge;
mod browser;
mod browser_filters;
mod channels;
pub mod citations;
mod compact;
pub mod config;
mod context_runtime;
mod debug_request;
mod decision_model;
mod delegation;
mod delegation_isolation;
mod demos;
pub mod desktop;
mod device_bridge;
mod excerpt;
mod experts;
mod exploration_workspace;
mod explorations;
mod export;
mod files;
mod follow_ups;
mod handoff;
mod hooks;
mod mandate_report;
mod mandates;
pub mod mcp;
mod mcp_oauth;
mod media_generation;
mod memory_tidy;
mod method_search;
mod model_view;
#[cfg(feature = "svg")]
mod native_document;
mod network;
mod origin;
mod output;
mod paper_freeze;
mod papers;
mod pet;
mod plugins;
mod progress;
mod project_archive;
mod project_folder;
mod project_reader;
mod project_sync;
pub mod queue;
mod quick_actions;
mod recaps;
mod remote_access;
mod remote_commands;
mod remote_dir;
mod remote_file;
mod research_archive;
mod research_tools;
mod review;
mod run_log;
mod runtime;
mod runtimes;
mod sample;
mod schedules;
mod session_import;
mod session_permissions;
mod session_reuse;
mod skill_store;
mod subagents;
mod subscriptions;
mod terminals;
#[cfg(test)]
mod tests;
mod toolchain;
mod tools_found;
mod trajectory;
mod turn_memory;
mod turn_undo;
mod updates;
mod webview_import;
mod workflows;
mod workspace_recovery;

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use config::Config;
use output::Session;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::{RwLock, Semaphore};
use wisp_dto::{native_conversations as dto, remote_access::RemoteRequest};
use wisp_store::Store;
/// A database a newer Wisp wrote is refused with this error; hosts explain it.
pub use wisp_store::{newer_schema_error, DatabaseKind, NewerSchemaError};
use wisp_sync::DirectRemoteHost;

const PROJECT: &str = "server";

/// What a conversation is told while an exploration round froze its
/// project, as the WebView says it.
const EXPLORATION_FROZEN_NOTE: &str = "An active isolated exploration has frozen project state for possible promotion. This separate mainline conversation remains available for normal discussion and read-only inspection, but project-mutating tools are unavailable. Do not attempt to write files, run commands or jobs, change project records, or call mutating external tools until the exploration round finishes.";
/// What a remote client may call over the encrypted tunnel, on this host
/// as on any other: the whole list the phones and the relay's page use.
const COMMANDS: &[&str] = wisp_dto::remote_access::COMMANDS;

/// A row of the conversation list, with what it is doing now: waiting for
/// an approval or an unread answer, running, or done.
fn session_info(
    row: wisp_store::SessionSearchResult,
    running: &HashSet<String>,
    awaiting: &HashSet<String>,
) -> wisp_dto::SessionSearchInfo {
    let status = if awaiting.contains(&row.id) {
        "needs_you"
    } else if running.contains(&row.id) {
        "running"
    } else if row.unseen && row.last_role.as_deref() == Some("assistant") {
        "needs_you"
    } else {
        "complete"
    };
    wisp_dto::SessionSearchInfo {
        id: row.id,
        project_id: row.project_id,
        project_name: row.project_name,
        title: row.title,
        ts: row.created_at,
        activity_at: row.activity_at,
        status: status.into(),
        shelved: row.shelved,
    }
}

#[derive(Clone)]
pub struct Server(Arc<Inner>);

/// What a conversation is called after its first message: the message on
/// one line, its whitespace and line breaks collapsed, at most 80
/// characters. A title with a line break in it breaks every list it is in.
pub(crate) fn title_of(subject: &str) -> String {
    subject
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

struct Inner {
    config: Config,
    store: Store,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    runs: wisp_runs::RunManager,
    epoch: String,
    sequence: AtomicU64,
    turns: Arc<Semaphore>,
    shutting_down: AtomicBool,
    /// The bridge to the browser extension, when it is on.
    browser: browser::Slot,
    /// The tunnel to a relay for remote web access, when it is on.
    remote: remote_access::Tunnel,
    /// The loop that fires scheduled tasks was started.
    scheduling: AtomicBool,
    admission: RwLock<()>,
    docx_review_write: tokio::sync::Mutex<()>,
    expert_write: tokio::sync::Mutex<()>,
    quick_action_write: tokio::sync::Mutex<()>,
    /// How far the project export or import under way has got.
    archive: crate::project_archive::TransferReporter,
    _lock: File,
    models: ModelFactory,
    /// The model new turns use. A desktop can replace it while running.
    model: std::sync::RwLock<desktop::ModelState>,
    secrets: Arc<dyn desktop::SecretStore>,
    /// The favorites library: a database of its own, opened when a desktop
    /// first asks for it, so a headless host never creates one.
    library: tokio::sync::OnceCell<wisp_store::LibraryStore>,
    /// Connections to the MCP servers the user added.
    mcp: mcp::Connections,
    mcp_oauth: tokio::sync::Mutex<mcp_oauth::State>,
    /// Credential edits/sign-out wait for an in-flight handshake, then close
    /// it; an old credential cannot open a connection after sign-out returns.
    mcp_access: tokio::sync::RwLock<()>,
    media_settings: tokio::sync::Mutex<()>,
    /// The install of Python, R and Node under the data directory.
    toolchain: toolchain::Slot,
    /// The native desktop's signed update download, shared by its windows.
    updates: wisp_app::gpui_updates::download::Updater,
    update_restart: Mutex<Option<(std::path::PathBuf, bool)>>,
    desktop_work: std::sync::atomic::AtomicUsize,
    /// Wisp's tools for ACP agents, served once the first one starts.
    bridge: tokio::sync::OnceCell<Arc<acp_bridge::Bridge>>,
    /// Subscription sign-ins under way.
    sign_ins: subscriptions::Attempts,
    /// Chat apps that talk to Wisp, and the target they share.
    channels: channels::Channels,
    /// The StickS3 desk display's listener on the local network.
    device: device_bridge::Slot,
    /// Per project: what turns hold shared and exploration changes alone.
    project_locks: explorations::ProjectActivityLocks,
    /// A parent conversation's next turn resumes to handle a subagent's
    /// report: what it is told, whether dispatching is held, and the
    /// original request.
    subagent_resumes: std::sync::Mutex<HashMap<String, (String, bool, String)>>,
    /// Conversations a background batch's result is being delivered to.
    delivering: std::sync::Mutex<HashSet<String>>,
    /// Runs moved to the background that a watcher here reports on.
    background_runs: std::sync::Mutex<HashSet<String>>,
    /// Told each time a Run moved to the background ended and its
    /// conversation got its message, so the desktop can raise a system
    /// notification.
    background_endings: tokio::sync::broadcast::Sender<background_runs::BackgroundRunEnded>,
    /// Conversations whose running turn corrects what an automatic review
    /// found; the review after it is not corrected again.
    corrections: std::sync::Mutex<HashSet<String>>,
    /// Conversations whose running turn goes on because a Stop hook asked;
    /// if it still asks when that turn ends, it is only said.
    stop_continued: std::sync::Mutex<HashSet<String>>,
    /// Corrections to start and queues to move on, for the worker that does
    /// it, one after another: a turn's end cannot start the next turn
    /// itself.
    to_correct: tokio::sync::mpsc::UnboundedSender<AfterTurn>,
    sweeping_deliveries: AtomicBool,
    /// The daily recap run is going.
    recapping: AtomicBool,
    /// The memory tidy is running.
    tidying: AtomicBool,
    /// Serializes making the research assistant's project.
    assistant_lock: tokio::sync::Mutex<()>,
    /// What evaluates a method search's candidates in place of the local
    /// Python; set by tests only.
    method_search_evaluator:
        std::sync::RwLock<Option<Arc<dyn method_search::prepare::MethodSearchEvaluator>>>,
    /// Terminals drawn in the window.
    terminals: terminals::Terminals,
}

/// Where a turn ran and who started it, for what follows it.
#[derive(Clone, Copy)]
struct TurnPlace<'a> {
    project: &'a str,
    root: &'a str,
    origin: channels::TurnOrigin,
    /// The turn is part of the conversation timer's turn.
    timer: bool,
}

/// A correction an automatic review asked for: the conversation, what it
/// is told, and where and by whom its turn was started; `timer` when the
/// turn it corrects was a conversation timer's, which it goes on with.
struct Correction {
    frame: String,
    prompt: String,
    project: String,
    root: String,
    origin: channels::TurnOrigin,
    timer: bool,
}

/// How a turn stands to the conversation's timer, whose firing replaces
/// the timer's previous turn (`wisp_store`'s `session_timer_turns`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimerTurn {
    /// Not the timer's: a timer turn left open (one that is over, or one
    /// a closed app left unfinished) is sealed before this one adds a row,
    /// so the timer's next firing never takes it away.
    No,
    /// The timer firing: its previous turn was cleared and a new range is
    /// opened before anything reads the transcript for the turn.
    Firing,
    /// A review's correction or a Stop hook's continuation of a timer
    /// turn: part of that turn while nothing sealed it, as the WebView's
    /// timer runs both inside its turn.
    Continuing,
}

/// Checks a request and folds its files into its message, as the WebView
/// saves them. Returns what a new conversation is named after.
pub(crate) async fn prepare_request(root: &str, request: &mut dto::SendRequest) -> Result<String> {
    ensure!(
        request.attachments.len() <= 20 && request.references.len() <= 20,
        "Attach at most 20 files and 20 references to one message"
    );
    for path in &request.attachments {
        files::attachable(std::path::Path::new(root), path).await?;
    }
    // What the turn is named after, before the file list is folded in.
    let subject = match request.message.trim() {
        "" => request.attachments.first().cloned().unwrap_or_default(),
        text => text.to_owned(),
    };
    // The same block the WebView saves, so a reloaded transcript shows
    // the files and the model sees their project-relative paths.
    request.message = dto::message_with_attachments(&request.message, &request.attachments);
    // A resumed turn carries no new message.
    ensure!(
        (request.resume || !request.message.trim().is_empty())
            && request.message.len() <= 128 * 1024,
        "Message must contain 1–131072 bytes"
    );
    ensure!(
        !request.request_id.trim().is_empty() && request.request_id.len() <= 128,
        "Invalid request ID"
    );
    Ok(subject)
}

/// What the worker does after a turn: start the correction a review asked
/// for, or send the next message waiting in a conversation.
enum AfterTurn {
    Correct(Correction),
    Drain(String),
}

/// What runs a turn: Wisp's own agent (with the model its side requests
/// use), or the ACP agent the conversation was given.
enum Engine {
    Wisp(Box<wisp_core::Agent>, wisp_llm::ProviderConfig),
    Acp(
        desktop::AcpAgent,
        acp_turn::Offered,
        acp_turn::PromptContext,
    ),
}

type ModelFactory =
    Arc<dyn Fn(wisp_llm::ProviderConfig) -> Box<dyn wisp_llm::Provider> + Send + Sync>;

impl Server {
    pub async fn open(config: Config) -> Result<Self> {
        Self::open_with(
            config,
            Arc::new(wisp_llm::build),
            Arc::new(desktop::Keyring),
        )
        .await
    }

    /// Explicit local action; intentionally absent from the remote allowlist.
    /// The desktop's OS folder picker is the authority to register this root.
    pub async fn register_local_project(&self, root: &std::path::Path) -> Result<String> {
        let _admission = self.0.admission.write().await;
        ensure!(
            !self.0.shutting_down.load(Ordering::Relaxed),
            "Host is shutting down"
        );
        let root = tokio::fs::canonicalize(root).await?;
        ensure!(root.is_dir(), "Select a project directory");
        ensure!(
            !self.0.config.data.starts_with(&root) && !root.starts_with(&self.0.config.data),
            "Keep project files separate from the host data directory"
        );
        let path = root.to_str().context("Project path must be UTF-8")?;
        for (id, _, existing, ..) in self.0.store.list_projects().await? {
            if std::path::Path::new(&existing) == root {
                return Ok(id);
            }
        }
        let name = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Workspace");
        let id = uuid::Uuid::new_v4().to_string();
        self.0.store.create_project(&id, name, path).await?;
        Ok(id)
    }

    /// Makes a new project, as the WebView's New project does: a folder
    /// named after it in `parent` (made when it is not there), registered
    /// under `name` with its description, and, when asked for, the standard
    /// research layout (data, analysis, results, figures and more) with
    /// its manifest. A folder that is already a project is refused.
    pub async fn create_local_project(
        &self,
        parent: &std::path::Path,
        name: &str,
        description: &str,
        standard_layout: bool,
    ) -> Result<String> {
        let name = name.trim();
        let description = description.trim();
        ensure!(!name.is_empty(), "Give the project a name");
        ensure!(
            name.chars().count() <= desktop::PROJECT_NAME_LIMIT
                && !name.chars().any(char::is_control),
            "A project name is one line of at most {} characters",
            desktop::PROJECT_NAME_LIMIT
        );
        ensure!(
            description.chars().count() <= desktop::PROJECT_DESCRIPTION_LIMIT,
            "Keep the description under {} characters",
            desktop::PROJECT_DESCRIPTION_LIMIT
        );
        let folder = desktop::project_folder_name(name);
        ensure!(
            !folder.is_empty(),
            "Give the project a name a folder can have"
        );
        let parent = tokio::fs::canonicalize(parent).await?;
        let root = parent.join(&folder);
        for (_, _, existing, ..) in self.0.store.list_projects().await? {
            ensure!(
                std::path::Path::new(&existing) != root,
                "This folder is already registered as a project."
            );
        }
        tokio::fs::create_dir_all(&root)
            .await
            .context("Could not make the project's folder")?;
        let id = self.register_local_project(&root).await?;
        if standard_layout {
            let (folder, layout_id, layout_name) = (root.clone(), id.clone(), name.to_owned());
            tokio::task::spawn_blocking(move || {
                project_archive::workspace_manifest::init_workspace_layout(
                    &folder,
                    &layout_id,
                    &layout_name,
                )
            })
            .await?
            .map_err(anyhow::Error::msg)?;
        }
        self.0.store.update_project(&id, name, description).await?;
        Ok(id)
    }

    #[cfg(test)]
    async fn open_with_models(config: Config, models: ModelFactory) -> Result<Self> {
        Self::open_with(config, models, Arc::new(desktop::MemorySecrets::default())).await
    }

    async fn open_with(
        mut config: Config,
        models: ModelFactory,
        secrets: Arc<dyn desktop::SecretStore>,
    ) -> Result<Self> {
        tokio::fs::create_dir_all(&config.data).await?;
        config.data = tokio::fs::canonicalize(&config.data).await?;
        tokio::fs::create_dir_all(&config.workspace).await?;
        config.workspace = tokio::fs::canonicalize(&config.workspace).await?;
        ensure!(
            !config.data.starts_with(&config.workspace),
            "Keep WISP_SERVER_DATA outside the public project workspace"
        );
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(config.data.join("server.lock"))?;
        lock.try_lock()
            .context("Another wisp-server already owns this data directory")?;
        // As the desktop opens it: with the registry of projects that keep
        // their own database in their folder.
        let store = Store::open_application(&config.data.join("wisp.sqlite")).await?;
        // The built-in project follows the configured workspace; its name is
        // the user's once they have changed it. A desktop that started
        // before it named the project left the headless host's name on it,
        // which it takes back for its own.
        let name = store
            .get_project(PROJECT)
            .await?
            .map(|(name, _)| name)
            .filter(|name| !name.trim().is_empty())
            .filter(|name| {
                name != config::HEADLESS_PROJECT_NAME
                    || config.built_in_project == config::HEADLESS_PROJECT_NAME
            })
            .unwrap_or_else(|| config.built_in_project.clone());
        store
            .create_project(PROJECT, &name, &config.workspace.to_string_lossy())
            .await?;
        // One project that cannot open (an offline folder, or a database a
        // newer Wisp wrote) must not keep the others from starting.
        for (id, ..) in store.list_projects().await? {
            if let Err(error) = store.interrupt_server_turns(&id).await {
                tracing::warn!(project_id = %id, error = %format!("{error:#}"), "Could not settle interrupted turns");
            }
        }
        // A promotion cut off mid-way is rolled back or finished before any
        // tool can touch a workspace, and disposed workspaces are swept.
        explorations::promotion::recover_incomplete_promotions(&store, &config.data).await;
        if let Err(error) =
            exploration_workspace::PersistentExplorationWorkspace::new(config.data.clone())
                .sweep_disposal_quarantine()
        {
            tracing::warn!(%error, "Could not sweep quarantined exploration workspaces");
        }
        // A delegated batch cut off by the app closing ends as failed; its
        // tasks are not started again.
        if let Err(error) = store.recover_interrupted_agent_workflows().await {
            tracing::warn!(%error, "Could not settle interrupted delegated batches");
        }
        // A method search the app closed on waits paused, before the Runs
        // are reconciled, which would otherwise mark it lost.
        if let Err(error) = store.recover_interrupted_method_search_runs().await {
            tracing::warn!(%error, "Could not pause interrupted method searches");
        }
        let runs = wisp_runs::RunManager::new();
        runs.recover(&store).await.map_err(anyhow::Error::msg)?;
        let routes = network::load(&store).await;
        // Programs the tools start take their route from here; the route is
        // one per process, as in the WebView desktop.
        wisp_tools::network::set_command_proxy(&routes.command_proxy_url);
        // Tools installed under the data directory lead PATH for the
        // commands and runs this host starts, as in the WebView desktop.
        wisp_tools::local_env::set_managed_path(toolchain::Layout::new(&config.data).path_dirs());
        let mcp = mcp::Connections::default();
        mcp.set_proxy(&routes.mcp_proxy_url);
        let model = match config.model.take() {
            Some(model) => desktop::ModelState::environment(model),
            None => desktop::ModelState::saved(&store, secrets.as_ref()).await,
        }
        .with_magpie(config.magpie.clone().map(config::ModelConfig::magpie));
        let (to_correct, corrections_asked) = tokio::sync::mpsc::unbounded_channel();
        let server = Self(Arc::new(Inner {
            config,
            store,
            sessions: Default::default(),
            runs,
            epoch: uuid::Uuid::new_v4().to_string(),
            sequence: AtomicU64::new(0),
            turns: Arc::new(Semaphore::new(4)),
            shutting_down: AtomicBool::new(false),
            browser: Default::default(),
            remote: Default::default(),
            scheduling: AtomicBool::new(false),
            admission: RwLock::new(()),
            docx_review_write: Default::default(),
            expert_write: Default::default(),
            quick_action_write: Default::default(),
            archive: Default::default(),
            _lock: lock,
            models,
            model: std::sync::RwLock::new(model),
            secrets,
            library: Default::default(),
            mcp,
            mcp_oauth: Default::default(),
            mcp_access: Default::default(),
            media_settings: Default::default(),
            toolchain: Default::default(),
            updates: wisp_app::gpui_updates::download::Updater::new(
                env!("CARGO_PKG_VERSION"),
                wisp_app::gpui_updates::target(std::env::consts::OS, std::env::consts::ARCH),
            ),
            update_restart: Default::default(),
            desktop_work: Default::default(),
            bridge: Default::default(),
            sign_ins: Default::default(),
            channels: Default::default(),
            device: Default::default(),
            project_locks: Default::default(),
            subagent_resumes: Default::default(),
            delivering: Default::default(),
            background_runs: Default::default(),
            background_endings: tokio::sync::broadcast::channel(64).0,
            corrections: Default::default(),
            stop_continued: Default::default(),
            to_correct,
            sweeping_deliveries: AtomicBool::new(false),
            recapping: AtomicBool::new(false),
            tidying: AtomicBool::new(false),
            assistant_lock: Default::default(),
            method_search_evaluator: Default::default(),
            terminals: Default::default(),
        }));
        server.start_corrections(corrections_asked);
        Ok(server)
    }

    /// Starts the corrections automatic reviews ask for and sends queued
    /// messages, one after another, for as long as the host is there.
    fn start_corrections(&self, mut asked: tokio::sync::mpsc::UnboundedReceiver<AfterTurn>) {
        let host = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            while let Some(next) = asked.recv().await {
                let Some(inner) = host.upgrade() else {
                    break;
                };
                match next {
                    AfterTurn::Correct(correction) => Self(inner).correct(correction).await,
                    AfterTurn::Drain(session) => Self(inner).drain(&session).await,
                }
            }
        });
    }

    /// Resumes a conversation to correct what its automatic review found.
    /// The findings are told to that turn only, as the WebView injects
    /// them; nothing is added to the conversation as said by the user.
    async fn correct(&self, correction: Correction) {
        let frame = correction.frame;
        self.0
            .subagent_resumes
            .lock()
            .unwrap()
            .insert(frame.clone(), (correction.prompt, false, String::new()));
        self.0.corrections.lock().unwrap().insert(frame.clone());
        let request = dto::SendRequest {
            session_id: frame.clone(),
            request_id: uuid::Uuid::new_v4().to_string(),
            message: String::new(),
            resume: true,
            resume_after: None,
            attachments: Vec::new(),
            references: Vec::new(),
            acp_agent_id: None,
        };
        let timer = if correction.timer {
            TimerTurn::Continuing
        } else {
            TimerTurn::No
        };
        if let Err(error) = self
            .start_turn_as(
                &correction.project,
                &correction.root,
                request,
                correction.origin,
                timer,
            )
            .await
        {
            self.0.subagent_resumes.lock().unwrap().remove(&frame);
            self.0.corrections.lock().unwrap().remove(&frame);
            tracing::warn!(%error, "Could not correct what the review found");
            // The timer turn it would have gone on with ends here, unless
            // another turn runs now (whose range that is).
            if correction.timer {
                let session = self.session(&frame);
                let _accept = session.accept.lock().await;
                if !session.live.lock().unwrap().running {
                    if let Err(error) = self.seal_timer_turn(&session, &frame).await {
                        tracing::warn!(%error, "Could not end the timer's turn");
                    }
                }
            }
        }
    }

    /// Model a conversation that chose `profile` runs on (an empty id is the
    /// default); empty until one is configured.
    fn model_id(&self, profile: &str) -> String {
        self.0.model.read().unwrap().model_id(profile)
    }

    fn session(&self, id: &str) -> Arc<Session> {
        self.0
            .sessions
            .lock()
            .unwrap()
            .entry(id.into())
            .or_default()
            .clone()
    }

    fn activity(&self) -> (HashSet<String>, HashSet<String>) {
        let mut running = HashSet::new();
        let mut awaiting = HashSet::new();
        for (id, session) in self.0.sessions.lock().unwrap().iter() {
            let live = session.live.lock().unwrap();
            if live.running {
                running.insert(id.clone());
            }
            if !live.approvals.is_empty() {
                awaiting.insert(id.clone());
            }
        }
        (running, awaiting)
    }

    async fn sessions(&self, project: Option<&str>) -> Result<Value> {
        Ok(serde_json::to_value(
            self.session_rows(project, "", false).await?,
        )?)
    }

    /// Recent conversations, or keyword matches when `query` is not empty.
    /// Only a keyword search may include archived conversations.
    async fn session_rows(
        &self,
        project: Option<&str>,
        query: &str,
        include_archived: bool,
    ) -> Result<Vec<wisp_dto::SessionSearchInfo>> {
        self.session_rows_window(project, query, include_archived, 0, 100)
            .await
    }

    /// [`Self::session_rows`] from the `offset`th on, at most `limit` (and
    /// never more than 100) of them: a later page of the same list.
    async fn session_rows_window(
        &self,
        project: Option<&str>,
        query: &str,
        include_archived: bool,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<wisp_dto::SessionSearchInfo>> {
        let (running, awaiting) = self.activity();
        Ok(self
            .0
            .store
            .search_sessions_window(
                project,
                query,
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
                None,
                project,
                &[],
                wisp_store::SessionSearchOptions {
                    include_shelved: include_archived,
                },
            )
            .await?
            .into_iter()
            .map(|row| session_info(row, &running, &awaiting))
            .collect())
    }

    /// One listed conversation of `project` by its id, whatever page it is
    /// on; `None` when it is not one of the project's.
    async fn session_row(
        &self,
        project: &str,
        id: &str,
    ) -> Result<Option<wisp_dto::SessionSearchInfo>> {
        let (running, awaiting) = self.activity();
        Ok(self
            .0
            .store
            .search_sessions_with_options(
                Some(project),
                "",
                1,
                Some(id),
                Some(project),
                &[],
                wisp_store::SessionSearchOptions::default(),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| session_info(row, &running, &awaiting)))
    }

    async fn execute(&self, request: RemoteRequest) -> Result<Value> {
        remote_commands::check(&request)?;
        if let Some(result) = self.remote_research(&request).await? {
            return Ok(result);
        }
        if request.command == "list_projects" {
            let (running, awaiting) = self.activity();
            let projects =
                wisp_app::projects::list_projects(&self.0.store, &running, &awaiting).await?;
            return Ok(serde_json::to_value(
                wisp_app::projects::available_remote_projects(&self.0.store, projects).await?,
            )?);
        }
        if request.command == "native_conversation_inbox" {
            let mut rows = self.sessions(None).await?;
            rows.as_array_mut()
                .unwrap()
                .retain(|row| row["status"] == "needs_you");
            return Ok(rows);
        }
        let project = request
            .project_id
            .as_deref()
            .context("A project is required")?;
        let (_, root) = self
            .0
            .store
            .get_project(project)
            .await?
            .context("Project not found")?;
        if request.command == "remote_sessions" {
            return self.sessions(Some(project)).await;
        }
        if request.command == "native_conversation_create" {
            let args: dto::CreateRequest = serde_json::from_value(request.args)?;
            ensure!(
                args.acp_agent_id.is_none(),
                "ACP sessions are not supported by this server"
            );
            let id = uuid::Uuid::new_v4().to_string();
            self.0
                .store
                .create_frame(&id, project, "main", &self.model_id(""))
                .await?;
            self.0
                .store
                .rename_session(&id, project, "New conversation")
                .await?;
            return Ok(id.into());
        }
        let id = request
            .args
            .get("session_id")
            .and_then(Value::as_str)
            .context("A conversation is required")?;
        ensure!(
            self.0.store.live_frame_project_id(id).await?.as_deref() == Some(project),
            "Conversation does not belong to the selected project"
        );
        match request.command.as_str() {
            "native_conversation_snapshot" => {
                let args: dto::SessionRequest = serde_json::from_value(request.args)?;
                self.snapshot(project, &args).await
            }
            "native_conversation_send" => {
                // `check` let through text and the pictures this client
                // sent, and no references.
                let args: dto::SendRequest = serde_json::from_value(request.args)?;
                self.refuse_remote_acp(&args.session_id).await?;
                self.start_turn(
                    project,
                    &root,
                    args,
                    queue::MessageOrigin::Remote.turn_origin(),
                )
                .await
            }
            "native_conversation_enqueue" => {
                let args: dto::SendRequest = serde_json::from_value(request.args)?;
                self.remote_enqueue(project, &root, args).await
            }
            "native_conversation_queue_action" => {
                let args = serde_json::from_value(request.args)?;
                self.remote_queue_action(project, args).await
            }
            "remote_attach_image" => self.remote_attach_image(&root, &request.args).await,
            "native_conversation_image" => self.remote_image(project, &request.args).await,
            "native_conversation_stop" => {
                let args: dto::SessionRequest = serde_json::from_value(request.args)?;
                self.session(&args.session_id).stop();
                Ok(Value::Null)
            }
            "native_conversation_approve" => {
                let args: dto::ApprovalRequest = serde_json::from_value(request.args)?;
                ensure!(
                    args.scope == dto::ApprovalScope::Once,
                    "Remote approvals apply once only"
                );
                let session = self.session(&args.session_id);
                let (_, sender) = session
                    .live
                    .lock()
                    .unwrap()
                    .approvals
                    .remove(&args.approval_id)
                    .context("Approval expired or already answered")?;
                sender
                    .send(if args.approved {
                        wisp_tools::ConfirmDecision::Approved
                    } else {
                        wisp_tools::ConfirmDecision::Denied {
                            feedback: args.feedback,
                        }
                    })
                    .map_err(|_| anyhow::anyhow!("Approval expired"))?;
                Ok(Value::Null)
            }
            "native_conversation_seen" => {
                self.0.store.mark_frame_seen(id).await?;
                Ok(Value::Null)
            }
            "native_conversation_panel_file_directory" | "native_conversation_panel_file_read" => {
                let args: wisp_dto::native_files::Request = serde_json::from_value(request.args)?;
                files::read(project, &root, &request.command, args).await
            }
            _ => bail!("Unsupported command"),
        }
    }

    async fn start(&self, project: &str, root: &str, request: dto::SendRequest) -> Result<Value> {
        self.start_turn(project, root, request, channels::TurnOrigin::Desktop)
            .await
    }

    /// Starts a turn. One a chat app or a lab member's mail started asks
    /// before every tool that changes something, whatever the conversation
    /// allows.
    async fn start_turn(
        &self,
        project: &str,
        root: &str,
        request: dto::SendRequest,
        origin: channels::TurnOrigin,
    ) -> Result<Value> {
        self.start_turn_as(project, root, request, origin, TimerTurn::No)
            .await
    }

    /// [`Self::start_turn`], for a turn that may go on with a timer's
    /// (a correction or Stop-hook continuation of one).
    async fn start_turn_as(
        &self,
        project: &str,
        root: &str,
        mut request: dto::SendRequest,
        origin: channels::TurnOrigin,
        timer: TimerTurn,
    ) -> Result<Value> {
        let subject = prepare_request(root, &mut request).await?;
        let session = self.session(&request.session_id);
        let _accept = session.accept.lock().await;
        self.accepted_turn(
            project,
            root,
            request,
            origin,
            subject,
            session.clone(),
            timer,
        )
        .await
    }

    /// The rest of starting a turn, once the conversation's accept lock is
    /// held by the caller and the request was prepared.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn accepted_turn(
        &self,
        project: &str,
        root: &str,
        request: dto::SendRequest,
        origin: channels::TurnOrigin,
        subject: String,
        session: Arc<Session>,
        timer: TimerTurn,
    ) -> Result<Value> {
        let _admission = self.0.admission.read().await;
        ensure!(
            !self.0.shutting_down.load(Ordering::Relaxed),
            "Server is shutting down"
        );
        // Hold this before reading exploration scope/freeze state, including
        // while prompt hooks and Reader prepare the turn. Otherwise a round
        // could start or end after those checks and before the turn launches.
        let activity = self
            .0
            .project_locks
            .project(project)
            .try_read_owned()
            .map_err(|_| {
                anyhow::anyhow!(
                    "This project is busy. Try again when the current project operation finishes."
                )
            })?;
        // A conversation whose research was archived is a record: it is
        // read, and work goes on in a new one.
        ensure!(
            !self.archived(&request.session_id).await?,
            "This conversation's research is archived and it is read-only; continue in a new conversation"
        );
        // A branch brought back into its source, or one whose source lost
        // the turn it split from, is read-only history, as in the WebView.
        self.ensure_not_frozen_branch(&request.session_id).await?;
        // An exploration's turns work in its own copy of the project. The
        // source of an exploration round is frozen; other conversations in
        // the project keep to tools that change nothing until it ends.
        let (working, scope) = explorations::service::working_project_in(
            &self.0.store,
            &self.0.config.data,
            &request.session_id,
        )
        .await
        .map_err(anyhow::Error::msg)?;
        let write_locked = explorations::service::conversation_project_write_locked(
            &self.0.store,
            &scope,
            Some(&request.session_id),
        )
        .await
        .map_err(anyhow::Error::msg)?;
        let working_root = working.root.to_string_lossy().into_owned();
        let in_exploration = matches!(scope, wisp_store::StateScope::Exploration { .. });
        let root: &str = if in_exploration { &working_root } else { root };
        let mut notes = Vec::new();
        if let Some(note) =
            explorations::service::exploration_runtime_injection(std::path::Path::new(root), &scope)
                .map_err(anyhow::Error::msg)?
        {
            notes.push(note);
        }
        if write_locked {
            notes.push(EXPLORATION_FROZEN_NOTE.to_owned());
        }
        // The research assistant's conversation never ends, so each turn
        // is told the date and time.
        if assistant::is_assistant(&request.session_id) {
            notes.push(assistant::now_note());
        }
        let isolation = wisp_runs::exploration_isolation::boundary_for_scope(&self.0.store, &scope)
            .await
            .map_err(anyhow::Error::msg)?;
        // Read once here: a change made while the turn runs applies to the next.
        let options = self.stored_options(&request.session_id).await?;
        // A conversation an ACP agent runs needs no model of Wisp's.
        let acp = acp_turn::agent_of(&self.0.store, &request.session_id).await?;
        if acp.is_some() {
            // ACP owns tools outside our bridge, so its own filesystem work
            // cannot be restricted by Wisp's read-only/exploration policy.
            // Match the WebView's boundary before hooks or any agent launch.
            ensure!(
                !write_locked,
                "exploration_mainline_frozen: ACP conversations cannot enforce the exploration read-only project lock; use the built-in Agent or finish the exploration round first."
            );
            ensure!(
                !in_exploration,
                "exploration_acp_unsupported: ACP conversations cannot run inside an exploration in the MVP."
            );
        }
        let model = match &acp {
            Some(_) => None,
            None => {
                // An expert with a model of its own runs on it.
                let profile = self.turn_profile(&options).await;
                let mut model = self.0.model.read().unwrap().pick(&profile)?;
                // Priority processing, where the model's service offers it.
                if options.fast && desktop::fast_available(&model.provider) {
                    model.provider.service_tier = Some(desktop::FAST_TIER.into());
                }
                // A subscription's token is refreshed before the turn.
                self.fresh_subscription(&mut model, &self.provider_of(&profile))
                    .await?;
                Some(model)
            }
        };
        let request_json = serde_json::to_string(&request)?;
        let reply = serde_json::to_value(dto::SendAccepted {
            request_id: request.request_id.clone(),
            session_id: request.session_id.clone(),
            epoch: self.0.epoch.clone(),
        })?;
        if let Some(saved) = self
            .0
            .store
            .server_turn_request(&request.session_id, &request.request_id)
            .await?
        {
            ensure!(
                saved == request_json,
                "Request ID was already used with different input"
            );
            return Ok(reply);
        }
        ensure!(
            !session.live.lock().unwrap().running,
            "A turn is already running in this conversation"
        );
        // A timer replaces its previous turn, which an ACP agent's own
        // history would still hold.
        ensure!(
            timer != TimerTurn::Firing || acp.is_none(),
            "Timers require a native Wisp conversation; ACP agents own their remote history."
        );
        // Every other turn first seals a timer turn left open, so the
        // timer's next firing never takes this one away.
        let timer_open = match timer {
            TimerTurn::Firing => true,
            TimerTurn::Continuing if session.live.lock().unwrap().timer_open => true,
            _ => {
                self.seal_timer_turn(&session, &request.session_id).await?;
                false
            }
        };
        // Your UserPromptSubmit hooks see a new message first: one can
        // refuse it, and what they print is context for the turn.
        let mut hook_failures = Vec::new();
        if !request.resume {
            let (hooks, notice) = hooks::TurnHooks::load(
                &self.0.store,
                project,
                std::path::Path::new(root),
                &request.session_id,
            )
            .await;
            let outcome = hooks
                .fire(
                    wisp_dto::HookEvent::UserPromptSubmit,
                    None,
                    serde_json::json!({ "prompt": request.message }),
                )
                .await;
            if let Some(reason) = outcome.block {
                bail!("Blocked by a UserPromptSubmit hook: {reason}");
            }
            if !outcome.context.is_empty() {
                notes.push(outcome.context);
            }
            hook_failures.extend(notice);
            hook_failures.extend(outcome.errors);
        }
        let permit = self
            .0
            .turns
            .clone()
            .try_acquire_owned()
            .context("Server is busy; at most four turns can run concurrently")?;
        // Only the desktop's own turns (and its subagents') may run with the
        // conversation's full access.
        // A mandate's conversation is given its brief and tools on every
        // turn; a message the researcher wrote answers its open request.
        let mandate = mandates::turn_context(
            &self.0.store,
            project,
            &request.session_id,
            (!request.resume && timer != TimerTurn::Firing).then_some(request.message.as_str()),
        )
        .await;
        let mandate_reviews = mandate
            .as_ref()
            .is_some_and(|mandate| mandate.review_mutations);
        // Conversation permission is consulted live by every approval. This
        // fixed flag is reserved for explicitly preapproved workflow scopes.
        let full_access = false;
        let lab_mail = origin == channels::TurnOrigin::LabMail;
        let dispatched_from = self.subagent_parent(&request.session_id).await;
        let session_permission = !mandate_reviews
            && origin != channels::TurnOrigin::BrowserPanel
            && !lab_mail
            && !write_locked
            && !options.plan_first
            && self.delegated_batch_of(&request.session_id).await.is_none();
        ensure!(
            dispatched_from.is_none()
                || request.resume
                || matches!(origin, channels::TurnOrigin::Subagent { .. }),
            "This subagent conversation only takes instructions from the conversation that started it."
        );
        let resumed = if request.resume {
            self.0
                .subagent_resumes
                .lock()
                .unwrap()
                .remove(&request.session_id)
        } else {
            None
        };
        let mut notes = notes;
        let subagents = match (&dispatched_from, resumed) {
            (Some(_), _) => None,
            (None, Some((prompt, held, authorization))) => {
                notes.push(prompt);
                Some(subagents::SubagentSetup {
                    authorization,
                    held,
                    unattended: origin != channels::TurnOrigin::Desktop,
                })
            }
            (None, None) => Some(subagents::SubagentSetup {
                authorization: request.message.clone(),
                held: false,
                unattended: origin != channels::TurnOrigin::Desktop,
            }),
        };
        let auto_review = options.auto_review;
        let plan_mode = options.plan_first;
        // The timer's previous turn goes before anything reads the
        // conversation for this one, and a new range opens where it ends.
        // A client that sees the generation move reads the rows again.
        if timer == TimerTurn::Firing {
            if self
                .0
                .store
                .clear_session_timer_turn(&request.session_id)
                .await?
                .is_some()
            {
                let mut live = session.live.lock().unwrap();
                live.generation = live.generation.wrapping_add(1);
            }
            self.0
                .store
                .begin_session_timer_turn(&request.session_id)
                .await?;
        }
        session.live.lock().unwrap().timer_open = timer_open;
        let reader = self.reader_job(&request, &options, model.as_ref()).await?;
        let engine = match (acp, model) {
            (Some(agent), _) => {
                if let Some(mandate) = &mandate {
                    notes.push(mandate.brief.clone());
                }
                let context = acp_turn::prompt_context(
                    &self.0.config,
                    &self.0.store,
                    project,
                    std::path::Path::new(root),
                    &request,
                    notes,
                )
                .await?;
                Engine::Acp(
                    agent,
                    self.bridge_offer(project, root, &request.session_id)
                        .await?,
                    context,
                )
            }
            (None, Some(model)) => {
                let mut notes = notes;
                if let Some(mandate) = &mandate {
                    notes.push(mandate.brief.clone());
                }
                let mut agent = self
                    .wisp_agent(
                        project, root, &request, &session, &options, &model, lab_mail, notes,
                        subagents,
                    )
                    .await?;
                if let Some(mandate) = &mandate {
                    for tool in self.mandate_tools(&mandate.mandate_id) {
                        agent.add_tool(tool);
                    }
                }
                Engine::Wisp(Box::new(agent), model.provider.clone())
            }
            (None, None) => unreachable!("a model is picked when no ACP agent runs"),
        };
        let page = self
            .0
            .store
            .load_session_transcript_page(&request.session_id, None, 20)
            .await?;
        self.0
            .store
            .accept_server_turn(&request.session_id, &request.request_id, &request_json)
            .await?;
        // The project's latest conversation, for the chat apps' target; a
        // timer's turn is not one the user sent, as in the WebView.
        if timer != TimerTurn::Firing {
            if let Err(error) = self.record_last_message_session(&request.session_id).await {
                tracing::warn!(%error, "Could not record the latest conversation");
            }
        }
        // A conversation a lab member's mail or a parent's dispatch opened
        // keeps the name it was given, and so does the research assistant's.
        let keep_name = lab_mail
            || matches!(origin, channels::TurnOrigin::Subagent { .. })
            || assistant::is_assistant(&request.session_id);
        if !keep_name && self.0.store.max_message_seq(&request.session_id).await? == 0
            || !keep_name
                && matches!(&engine, Engine::Wisp(agent, _) if !agent
                .ctx
                .messages
                .iter()
                .any(|msg| msg.role == wisp_llm::Role::User))
        {
            let title = title_of(&subject);
            if let Err(error) = self
                .0
                .store
                .rename_session(&request.session_id, project, &title)
                .await
            {
                tracing::warn!(%error, "Could not name the new conversation");
            }
        }
        if self
            .0
            .corrections
            .lock()
            .unwrap()
            .contains(&request.session_id)
        {
            session.live.lock().unwrap().review_transitions.push(
                page.latest_seq,
                wisp_dto::ReviewTransitionPhase::Correcting,
                match &engine {
                    Engine::Wisp(_, model) => Some(model.model.clone()),
                    Engine::Acp(..) => None,
                },
            );
        }
        self.begin_turn(&session, page, &request.request_id);
        if mandate_reviews {
            session.live.lock().unwrap().review_required_turn = Some(request.request_id.clone());
        }
        if session_permission {
            session.live.lock().unwrap().session_permission_turn = Some(request.request_id.clone());
        }
        session
            .live
            .lock()
            .unwrap()
            .hook_failures
            .extend(hook_failures);
        let server = self.clone();
        let (project_of_turn, root_of_turn) = (project.to_owned(), root.to_owned());
        let session = session.clone();
        let project = project.to_string();
        let root = std::path::PathBuf::from(root);
        tokio::spawn(async move {
            let inner = server.clone();
            let running = session.clone();
            let input = request.clone();
            let (task, side_model) = match engine {
                Engine::Wisp(mut agent, side_model) => (
                    tokio::spawn(async move {
                        if let Some(note) =
                            project_reader::turn_evidence(reader, &inner.0.store, &running, &input)
                                .await?
                        {
                            agent.ctx.inject_user(note);
                            agent.ctx.prefix_runtime_injections_to_user();
                        }
                        runtime::run(
                            inner.0.store.clone(),
                            *agent,
                            running,
                            project,
                            input,
                            full_access,
                            plan_mode,
                            root,
                            runtime::TurnScope {
                                lab_mail,
                                write_locked,
                                isolation,
                                state: scope,
                            },
                        )
                        .await
                    }),
                    Some(side_model),
                ),
                Engine::Acp(agent, offered, context) => (
                    tokio::spawn(async move {
                        let evidence =
                            project_reader::turn_evidence(reader, &inner.0.store, &running, &input)
                                .await?;
                        acp_turn::run(
                            inner.0.store.clone(),
                            running,
                            project,
                            input,
                            acp_turn::ToolPolicy {
                                full_access,
                                plan_mode,
                                lab_mail,
                                write_locked,
                                isolation,
                            },
                            root,
                            agent,
                            offered,
                            context,
                            evidence,
                            None,
                        )
                        .await
                    }),
                    None,
                ),
            };
            server
                .end_turn(
                    &request,
                    &session,
                    task,
                    permit,
                    activity,
                    side_model,
                    auto_review,
                    TurnPlace {
                        project: &project_of_turn,
                        root: &root_of_turn,
                        origin,
                        timer: timer_open,
                    },
                )
                .await;
        });
        Ok(reply)
    }

    /// The bridge, started the first time an ACP agent needs it.
    async fn bridge(&self) -> Result<Arc<acp_bridge::Bridge>> {
        self.0
            .bridge
            .get_or_try_init(acp_bridge::Bridge::start)
            .await
            .cloned()
    }

    /// Wisp's science tools for the ACP agent of a conversation, as of
    /// this turn: what the bridge is to offer it.
    pub(crate) async fn bridge_offer(
        &self,
        project: &str,
        root: &str,
        frame: &str,
    ) -> Result<acp_turn::Offered> {
        let (mut tools, hidden) = runtime::bridge_tools(
            &self.0.config,
            &self.0.store,
            self.0.runs.clone(),
            project,
            std::path::Path::new(root),
            frame,
            &self.service_keys().await,
            self.turn_mcp_tools(project).await,
        )
        .await;
        tools.extend(self.media_tools(frame).await);
        if self.subagent_parent(frame).await.is_none() {
            tools.extend(self.delegation_tools(project, root, frame).await);
            tools.push(acp_questions::tool(self, project, frame));
        }
        if let Some(bridge) = self.0.browser.bridge() {
            tools.extend(browser::tools(&bridge, &self.0.store));
        }
        let capabilities = acp_capabilities::tool(self, project, frame, &tools, &hidden);
        tools.push(capabilities);
        Ok(acp_turn::Offered {
            bridge: self.bridge().await?,
            tools,
            hidden,
        })
    }

    /// The Wisp agent that runs a turn, with its model, tools and context.
    async fn wisp_agent(
        &self,
        project: &str,
        root: &str,
        request: &dto::SendRequest,
        session: &Arc<Session>,
        options: &desktop::ConversationOptions,
        model: &config::ModelConfig,
        lab_mail: bool,
        notes: Vec<String>,
        subagents: Option<subagents::SubagentSetup>,
    ) -> Result<wisp_core::Agent> {
        self.wisp_agent_with_resources(
            project, root, request, session, options, model, lab_mail, notes, subagents, None,
        )
        .await
    }

    /// An approved task supplies only its frozen connector grant. Ordinary
    /// conversations discover their current connectors as before.
    async fn wisp_agent_with_resources(
        &self,
        project: &str,
        root: &str,
        request: &dto::SendRequest,
        session: &Arc<Session>,
        options: &desktop::ConversationOptions,
        model: &config::ModelConfig,
        lab_mail: bool,
        notes: Vec<String>,
        subagents: Option<subagents::SubagentSetup>,
        resources: Option<Vec<Box<dyn wisp_tools::Tool>>>,
    ) -> Result<wisp_core::Agent> {
        let subagent = self.subagent_model_for(&request.session_id, model).await;
        let restricted_resources = resources.is_some();
        let extra_tools = match resources {
            Some(tools) => tools,
            None => self.turn_mcp_tools(project).await,
        };
        // A lab member's agent can list the lab and write to its members.
        let member = self.is_lab_member().await;
        // A turn another member's mail started reads only its own project,
        // so it is not pointed at the knowledge base.
        let knowledge_base = match member && !lab_mail {
            true => self.lab_knowledge_base_root().await,
            false => None,
        };
        let lab = runtime::LabTurn {
            context: member.then(|| channels::lab_mail::turn_context(knowledge_base.as_deref())),
            mail: lab_mail,
            notes,
        };
        let mut agent = runtime::build(
            &self.0.config,
            model,
            &self.0.store,
            self.0.runs.clone(),
            project,
            root,
            &request.session_id,
            &session,
            &self.0.models,
            (!options.reasoning_effort.is_empty()).then(|| options.reasoning_effort.clone()),
            &request.references,
            options.plan_first,
            &self.service_keys().await,
            extra_tools,
            restricted_resources,
            &subagent,
            self.decision_model_in_use().await,
            self.0.browser.bridge(),
            lab,
        )
        .await?;
        // Dedicated media models supply tools without becoming chat models.
        for tool in self.media_tools(&request.session_id).await {
            agent.add_tool(tool);
        }
        // A model that cannot see is told what attached pictures show by
        // one that can, as the WebView's image model does.
        if !model.supports_vision {
            if let Some(reader) = self.picture_reader().await {
                let mut cfg = reader.provider.with_session_id(&request.session_id);
                let network = network::load(&self.0.store).await;
                network::route_model(&mut cfg.proxy, &network);
                agent.vision_provider = Some((self.0.models)(cfg));
            }
        }
        // A top-level conversation can run subagents; a subagent cannot,
        // and asks its parent rather than the researcher.
        match subagents {
            Some(setup) => {
                for tool in self.subagent_tools(project, &request.session_id, setup) {
                    agent.add_tool(tool);
                }
                // And hand bounded work to temporary agents.
                for tool in self
                    .delegation_tools(project, root, &request.session_id)
                    .await
                {
                    agent.add_tool(tool);
                }
            }
            None => {
                let keep: Vec<String> = agent
                    .tools
                    .names()
                    .into_iter()
                    .filter(|name| !subagents::WITHHELD.contains(name))
                    .map(str::to_owned)
                    .collect();
                let tools = std::mem::replace(&mut agent.tools, wisp_tools::Registry::builtins());
                agent.tools = tools.filtered(&keep);
            }
        }
        // The research assistant keeps to its own tools and prompt.
        if assistant::is_assistant(&request.session_id) {
            self.shape_assistant(&mut agent).await?;
            return Ok(agent);
        }
        if member {
            agent.add_tool(Box::new(channels::lab_mail::LabMembersTool {
                server: self.clone(),
            }));
            agent.add_tool(Box::new(channels::lab_mail::LabSendTool {
                server: self.clone(),
                frame: request.session_id.clone(),
            }));
        }
        Ok(agent)
    }

    /// Marks the conversation's turn as running, with what it had so far.
    fn begin_turn(&self, session: &Session, page: wisp_store::SessionTranscriptPage, turn: &str) {
        let mut live = session.live.lock().unwrap();
        live.running = true;
        live.turn_id = turn.into();
        live.session_permission_turn = None;
        live.review_required_turn = None;
        live.explicit_approvals.clear();
        live.guidable = true;
        session.guidance.lock().unwrap().clear();
        live.generation = live.generation.wrapping_add(1);
        live.error = None;
        live.usage = None;
        // They were about the answer before this turn.
        live.follow_ups.clear();
        live.suggesting = false;
        live.review = None;
        live.reviewing = false;
        live.memory_proposal = None;
        live.proposing = false;
        live.stop_reason = None;
        live.hook_failures.clear();
        live.recovery = None;
        live.recovered_after = None;
        // The latest request is this turn's from now on.
        live.context = None;
        session.suggested.notify_waiters();
        live.calls.clear();
        live.provenance.clear();
        live.reasoning.clear();
        live.written.clear();
        live.draft.clear();
        live.message_seqs = page.messages.iter().map(|(seq, _)| *seq).collect();
        live.resources = page.resources;
        live.saved_through = page.latest_seq;
        live.messages = page.messages.into_iter().map(|(_, msg)| msg).collect();
        live.next_before_seq = page.next_before_seq;
        live.user_offset = page.user_offset;
        session.cancel.store(false, Ordering::Relaxed);
    }

    /// Records how a turn ended and frees its place; after a Wisp turn
    /// that answered, asks what could come next and reviews it.
    async fn end_turn(
        &self,
        request: &dto::SendRequest,
        session: &Arc<Session>,
        task: tokio::task::JoinHandle<Result<()>>,
        permit: tokio::sync::OwnedSemaphorePermit,
        activity: tokio::sync::OwnedRwLockReadGuard<()>,
        side_model: Option<wisp_llm::ProviderConfig>,
        auto_review: bool,
        place: TurnPlace<'_>,
    ) {
        let mut error = match task.await {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(network::explain(&self.0.store, &format!("{e:#}")).await),
            Err(_) => Some("Agent task stopped unexpectedly".into()),
        };
        if let Err(e) = self
            .0
            .store
            .finish_server_turn(&request.session_id, &request.request_id, error.as_deref())
            .await
        {
            error = Some(format!("Could not save turn completion: {e}"));
        }
        // The turn's work is done: the project is free before anyone sees
        // the turn over, so an exploration can start from its answer at
        // once, while follow-ups and the review are still being asked for.
        drop(activity);
        // The tabs the turn opened in the browser are closed or offered.
        self.browser_turn_over(&request.request_id);
        let succeeded = error.is_none();
        let observer_error = error.clone();
        let answered = succeeded && side_model.is_some();
        // A timer's turn is not followed by suggestions or a memory
        // proposal, as the WebView's is not; it is still reviewed.
        let asks = answered && !place.timer;
        let ended = {
            let mut live = session.live.lock().unwrap();
            live.running = false;
            live.guidable = false;
            live.generation = live.generation.wrapping_add(1);
            live.approvals.clear();
            live.questions.clear();
            live.messages.clear();
            live.draft.clear();
            live.reasoning.clear();
            live.recovery = None;
            if !succeeded {
                live.recovered_after = None;
            }
            live.error = error;
            // Set with the turn's end, so whoever sees the turn over
            // can wait for the questions without missing them.
            live.suggesting = asks;
            live.reviewing = answered && auto_review;
            live.proposing = asks;
            live.generation
        };
        // The turn is over: what follows is not one of the four.
        drop(permit);
        session.publish(
            &request.request_id,
            output::TurnEvent::Finished(observer_error),
        );
        let frame = &request.session_id;
        match (answered, side_model) {
            (true, Some(side_model)) => {
                let (for_suggestions, for_memory) = (side_model.clone(), side_model.clone());
                tokio::join!(
                    async {
                        if asks {
                            self.suggest_follow_ups(frame, session, for_suggestions, ended)
                                .await;
                        }
                    },
                    async {
                        if asks {
                            self.propose_memory_after_turn(frame, session, for_memory, ended)
                                .await;
                        }
                    },
                    async {
                        // A correction the review asks for goes before
                        // what was queued, as the WebView's review runs
                        // before its queue moves. Stop hooks look at the
                        // turn once it is corrected, at that turn's end.
                        let corrected = self
                            .review_after_turn(
                                frame,
                                session,
                                side_model,
                                ended,
                                auto_review,
                                place,
                            )
                            .await;
                        let continued =
                            corrected || self.stop_hooks_after_turn(frame, session, place).await;
                        // A timer turn that nothing goes on with ends here.
                        if place.timer && !continued {
                            self.seal_timer_turn_at_end(session, frame).await;
                        }
                        self.drain_later(frame);
                    },
                );
            }
            _ => {
                let continued =
                    succeeded && self.stop_hooks_after_turn(frame, session, place).await;
                if place.timer && !continued {
                    self.seal_timer_turn_at_end(session, frame).await;
                }
                self.drain_later(frame)
            }
        }
    }

    /// Seals the conversation's open timer turn, if there is one, so what
    /// comes next is not the timer's to take away. The caller holds the
    /// conversation's accept lock, or adds nothing while a turn runs.
    pub(crate) async fn seal_timer_turn(&self, session: &Session, frame: &str) -> Result<()> {
        self.0.store.finish_session_timer_turn(frame).await?;
        session.live.lock().unwrap().timer_open = false;
        Ok(())
    }

    /// Seals a timer turn that has ended, unless a turn started since
    /// (which sealed it first). No firing starts while it is open.
    async fn seal_timer_turn_at_end(&self, session: &Session, frame: &str) {
        let _accept = session.accept.lock().await;
        let current = {
            let live = session.live.lock().unwrap();
            live.timer_open && !live.running
        };
        if current {
            if let Err(error) = self.seal_timer_turn(session, frame).await {
                tracing::warn!(%error, "Could not end the timer's turn");
            }
        }
    }

    /// Your Stop hooks, after a turn that ended well: one that blocks has the
    /// turn go on once with its reason; if it still blocks after that, it is
    /// only said.
    /// True when the turn goes on with the hook's reason.
    async fn stop_hooks_after_turn(
        &self,
        frame: &str,
        session: &Session,
        place: TurnPlace<'_>,
    ) -> bool {
        let again = self.0.stop_continued.lock().unwrap().remove(frame);
        let (hooks, _) = hooks::TurnHooks::load(
            &self.0.store,
            place.project,
            std::path::Path::new(place.root),
            frame,
        )
        .await;
        let outcome = hooks
            .fire(
                wisp_dto::HookEvent::Stop,
                None,
                serde_json::json!({ "stop_hook_active": again }),
            )
            .await;
        let mut failures = outcome.errors.clone();
        let mut continued = false;
        match outcome.block {
            Some(reason) if again => failures.push(format!(
                "A Stop hook still blocks after one continuation: {reason}"
            )),
            Some(reason) if !self.0.shutting_down.load(Ordering::Relaxed) => {
                continued = true;
                self.0
                    .stop_continued
                    .lock()
                    .unwrap()
                    .insert(frame.to_owned());
                let _ = self.0.to_correct.send(AfterTurn::Correct(Correction {
                    frame: frame.to_owned(),
                    prompt: format!(
                        "A Stop hook asked you to keep working before finishing:\n{reason}"
                    ),
                    project: place.project.to_owned(),
                    root: place.root.to_owned(),
                    origin: place.origin,
                    timer: place.timer,
                }));
            }
            _ => {}
        }
        if !failures.is_empty() {
            session.live.lock().unwrap().hook_failures.extend(failures);
        }
        continued
    }

    /// Has the turn that just ended reviewed, when its conversation asks
    /// for that and the turn has something to check, and keeps the report
    /// for the conversation's status unless a newer turn began meanwhile.
    async fn review_after_turn(
        &self,
        frame: &str,
        session: &Session,
        model: wisp_llm::ProviderConfig,
        ended: u64,
        wanted: bool,
        place: TurnPlace<'_>,
    ) -> bool {
        // The turn that ended corrected an earlier review: this one only
        // checks the correction.
        let follow_up = self.0.corrections.lock().unwrap().remove(frame);
        if !wanted {
            return false;
        }
        let mut through = 0;
        let found = async {
            anyhow::ensure!(
                !self.0.shutting_down.load(Ordering::Relaxed),
                "The app is closing"
            );
            let numbered = self.numbered_transcript(frame).await?;
            through = numbered.last().map_or(0, |(seq, _)| *seq);
            let messages: Vec<_> = numbered.into_iter().map(|(_, message)| message).collect();
            if !review::worth_reviewing(&messages) {
                return Ok(None);
            }
            let reviewer = self.reviewer(model).await;
            {
                let mut live = session.live.lock().unwrap();
                if live.generation != ended {
                    return Ok(None);
                }
                live.review_transitions.push(
                    through,
                    wisp_dto::ReviewTransitionPhase::Reviewing,
                    None,
                );
            }
            let review = review::ask(reviewer.as_ref(), &messages).await?;
            self.keep_review(frame, through, &review).await;
            Ok(Some(review))
        }
        .await;
        let found = match found {
            Ok(found) => found.map(Ok),
            Err(error) => {
                let said = network::explain(&self.0.store, &format!("{error:#}")).await;
                Some(Err(said))
            }
        };
        // What was found is corrected once, as the WebView does: the turn
        // is resumed with the findings, and what it then says is reviewed.
        let to_correct = match &found {
            Some(Ok(review)) if !review.findings.is_empty() && !follow_up => Some(review.clone()),
            _ => None,
        };
        let current = {
            let mut live = session.live.lock().unwrap();
            let current = live.generation == ended;
            if current {
                if found.as_ref().is_some_and(|result| {
                    result
                        .as_ref()
                        .is_ok_and(|review| review.findings.is_empty())
                }) {
                    live.review_transitions.push(
                        through,
                        wisp_dto::ReviewTransitionPhase::Passed,
                        None,
                    );
                }
                live.review = found;
                live.reviewing = false;
            }
            current
        };
        session.suggested.notify_waiters();
        match (current, to_correct) {
            (true, Some(review)) if !self.0.shutting_down.load(Ordering::Relaxed) => {
                let _ = self.0.to_correct.send(AfterTurn::Correct(Correction {
                    frame: frame.to_owned(),
                    prompt: review.correction(),
                    project: place.project.to_owned(),
                    root: place.root.to_owned(),
                    origin: place.origin,
                    timer: place.timer,
                }));
                true
            }
            _ => false,
        }
    }

    /// Whether a conversation's research has been frozen as an archive.
    pub(crate) async fn archived(&self, session: &str) -> Result<bool> {
        Ok(self
            .0
            .store
            .research_archive(session)
            .await?
            .is_some_and(|archive| archive.frozen_at.is_some()))
    }

    /// Refuses, with the WebView's words, to add to a branch frozen as
    /// read-only history (merged back, or its source lost the turn it
    /// split from). The rule is the store's, which the WebView shares.
    pub(crate) async fn ensure_not_frozen_branch(&self, session: &str) -> Result<()> {
        ensure!(
            !self.0.store.session_branch_frozen(session).await?,
            wisp_store::FROZEN_BRANCH_REFUSAL
        );
        Ok(())
    }

    /// Refuses, with the Tauri desktop's words for its native clients, to
    /// hand off, review or move away a branch frozen as read-only history.
    /// The rule is the store's, which that desktop shares.
    pub(crate) async fn ensure_branch_changeable(&self, session: &str) -> Result<()> {
        ensure!(
            !self.0.store.session_branch_frozen(session).await?,
            wisp_store::FROZEN_BRANCH_CHANGE_REFUSAL
        );
        Ok(())
    }

    /// Asks the conversation's model what could be asked next and keeps
    /// the answer for the snapshot, unless a newer turn began meanwhile.
    /// A failure costs the user nothing but the suggestions.
    async fn suggest_follow_ups(
        &self,
        frame: &str,
        session: &Session,
        mut model: wisp_llm::ProviderConfig,
        ended: u64,
    ) {
        let store = &self.0.store;
        let found = async {
            if self.0.shutting_down.load(Ordering::Relaxed) || !follow_ups::enabled(store).await {
                return Ok(vec![]);
            }
            let messages = store
                .load_recent_turn_preview_messages(frame, follow_ups::TURNS)
                .await?;
            // The call goes the way the turn went, and is kept short.
            let routes = network::load(store).await;
            network::route_model(&mut model.proxy, &routes);
            model.max_tokens = follow_ups::MAX_TOKENS;
            let provider = (self.0.models)(model);
            follow_ups::suggest(provider.as_ref(), &messages).await
        }
        .await;
        let questions = found.unwrap_or_else(|error| {
            tracing::warn!(%frame, "No follow-up questions: {error:#}");
            vec![]
        });
        {
            // A newer turn has its own questions to wait for.
            let mut live = session.live.lock().unwrap();
            if live.generation == ended {
                live.follow_ups = questions;
                live.suggesting = false;
            }
        }
        session.suggested.notify_waiters();
    }

    async fn snapshot(&self, project: &str, request: &dto::SessionRequest) -> Result<Value> {
        let session = self.session(&request.session_id);
        loop {
            let generation = session.live.lock().unwrap().generation;
            if let Some(snapshot) = self
                .snapshot_at_generation(project, request, &session, generation)
                .await?
            {
                return Ok(snapshot);
            }
        }
    }

    async fn snapshot_at_generation(
        &self,
        project: &str,
        request: &dto::SessionRequest,
        session: &Session,
        generation: u64,
    ) -> Result<Option<Value>> {
        let options = self.stored_options(&request.session_id).await?;
        let archived = self.archived(&request.session_id).await?;
        let profile = self.turn_profile(&options).await;
        let page = self
            .0
            .store
            .load_session_transcript_page(&request.session_id, request.before_seq, 20)
            .await?;
        let questions = if request.before_seq.is_none() {
            self.0
                .store
                .ask_user_rows_for_frame(&request.session_id)
                .await?
        } else {
            Vec::new()
        };
        #[cfg(test)]
        {
            let pause = session.snapshot_after_read.lock().unwrap().take();
            if let Some((loaded, resume)) = pause {
                let _ = loaded.send(());
                let _ = resume.await;
            }
        }
        let turn = self.0.store.latest_server_turn(&request.session_id).await?;
        let runs = self.0.store.list_runs_by_project(project).await?;
        // The conversation's runs still going that the user moved to the
        // background, for their cards.
        let mut backgrounded = HashSet::new();
        for run in &runs {
            if !run.status.is_terminal()
                && run.frame_id.as_deref() == Some(&request.session_id)
                && self.0.store.run_background_requested(&run.id).await?
            {
                backgrounded.insert(run.id.clone());
            }
        }
        let mut outcomes: HashMap<_, _> = self
            .0
            .store
            .load_session_ui_events(&request.session_id)
            .await?
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<output::OutcomeEvent>(&raw).ok())
            .filter(|event| event.kind == "ServerToolResult")
            .map(|event| (event.outcome.call_id.clone(), event.outcome))
            .collect();
        // The agent that runs the conversation, when one does.
        let model_id = match options.acp_agent.as_str() {
            "" => self.model_id(&profile),
            id => acp_agents::list(&self.0.store)
                .await
                .into_iter()
                .find(|agent| agent.id == id)
                .map(|agent| agent.label)
                .unwrap_or_else(|| "ACP agent".into()),
        };
        let exploration = self.exploration_state(project, &request.session_id).await;
        let dispatched = self.subagent_parent(&request.session_id).await.is_some();
        let frozen_branch = self
            .0
            .store
            .session_branch_frozen(&request.session_id)
            .await?;
        // Where the conversation was compacted, on this page. While a turn
        // runs the newest page is what the turn started from; a turn and
        // its end change the generation checked below, so this agrees with
        // the rows it is placed among.
        let started_from = {
            let live = session.live.lock().unwrap();
            (live.running && request.before_seq.is_none())
                .then(|| (live.message_seqs.clone(), live.saved_through))
        };
        let page_seqs: Vec<i64> = page.messages.iter().map(|(seq, _)| *seq).collect();
        // Only for a client that asked: others would show the row's text.
        let mut compactions = if request.compaction_rows {
            self.compaction_rows(
                &request.session_id,
                started_from.as_ref().map_or(&page_seqs, |(seqs, _)| seqs),
                request.before_seq,
                started_from.as_ref().map(|(_, through)| *through),
                page.latest_seq,
                archived,
            )
            .await?
        } else {
            Vec::new()
        };
        // What waits for the turn to end, as the WebView's queue shows it.
        // Read before the live state: the queue is not part of a generation.
        let queue = wisp_dto::native_queue::QueueSnapshot {
            items: session
                .queue
                .lock()
                .unwrap()
                .list()
                .iter()
                .map(queue::QueuedMessage::item)
                .collect(),
            outcomes: Vec::new(),
            can_cut_in: options.acp_agent.is_empty(),
        };
        let live = session.live.lock().unwrap();
        // Completion clears the live transcript only after persisting it. If it
        // crossed these store reads, reload instead of returning an old page as
        // complete. A generation also detects a whole turn starting and ending.
        if live.generation != generation {
            return Ok(None);
        }
        if request.review_transition_rows {
            compactions.extend(live.review_transitions.rows(
                started_from.as_ref().map_or(&page_seqs, |(seqs, _)| seqs),
                request.before_seq,
            ));
        }
        let use_live = live.running && request.before_seq.is_none();
        let seqs: Vec<i64> = page.messages.iter().map(|(seq, _)| *seq).collect();
        let saved: Vec<_> = page.messages.into_iter().map(|(_, msg)| msg).collect();
        let mut items = if use_live {
            runtime::items_with_resources(&live.messages, &live.message_seqs, &live.resources)
        } else {
            runtime::items_with_resources(&saved, &seqs, &page.resources)
        };
        outcomes.extend(live.outcomes.clone());
        for item in &mut items {
            if let Some(outcome) = item.call_id.as_ref().and_then(|id| outcomes.get(id)) {
                item.ok = Some(outcome.ok);
                item.duration_ms = Some(outcome.duration_ms);
            }
        }
        let states: Vec<runtime::RunState> = runs.iter().map(Into::into).collect();
        runtime::annotate_runs(&mut items, &states, &request.session_id);
        runtime::annotate_plans(&mut items);
        // Reviews kept with the conversation, after what each one read, and
        // the compactions, after the last message saved before each.
        if use_live {
            let started = live.message_seqs.len().min(live.messages.len());
            runtime::place_after(
                &mut items,
                &live.message_seqs[..started],
                &live.messages[..started],
                compactions,
            );
        } else {
            let mut placed = runtime::review_rows(&page.reviews);
            placed.extend(compactions);
            review::order_transitions(&mut placed);
            runtime::place_after(&mut items, &seqs, &saved, placed);
        }
        // A branch's summary brought back here shows as a card of its own.
        runtime::mark_branch_merges(&mut items, &page.branch_merges);
        if use_live && !live.draft.is_empty() {
            items.push(runtime::item("assistant", &live.draft));
        }
        items.extend(acp_questions::items(&live, &questions));
        let approvals: Vec<_> = live
            .approvals
            .values()
            .map(|(value, _)| value.clone())
            .collect();
        let error = live
            .error
            .clone()
            .or_else(|| turn.as_ref().and_then(|turn| turn.error.clone()));
        // Only the text of a failure is kept, so it is read from that, for
        // a conversation Wisp runs: an ACP agent keeps its own context.
        let error_kind = error
            .as_deref()
            .filter(|error| {
                options.acp_agent.is_empty() && wisp_llm::is_context_overflow_message(error)
            })
            .map(|_| dto::TurnErrorKind::ContextTooLong);
        // Only while the turn runs: one that ended has nothing to retry.
        let stream_recovery = live.recovery.clone().filter(|_| live.running);
        let stream_recovered_after = live
            .recovered_after
            .filter(|_| error.is_none() && !session.cancel.load(Ordering::Relaxed));
        let snapshot = dto::Snapshot {
            magpie: self.0.model.read().unwrap().magpie_info(),
            schema: dto::SCHEMA.into(),
            epoch: self.0.epoch.clone(),
            sequence: self.0.sequence.fetch_add(1, Ordering::Relaxed),
            project_id: project.into(),
            session_id: request.session_id.clone(),
            exploration,
            branches: vec![],
            items,
            next_before_seq: if use_live {
                live.next_before_seq
            } else {
                page.next_before_seq
            },
            // Where the page starts among the user's messages: it moves when
            // rows before it are taken away (a timer replacing its turn), so
            // a client drops the earlier pages it loaded and reads them again.
            user_offset: if use_live {
                live.user_offset
            } else {
                page.user_offset
            },
            running: live.running,
            stopping: live.running && session.cancel.load(Ordering::Relaxed),
            activity_status: None,
            // A subagent's conversation is watched, not written to, and a
            // frozen branch is read as history.
            read_only: archived || dispatched || frozen_branch,
            // And why, so a client need not guess which.
            read_only_reason: if archived {
                Some(dto::ReadOnlyReason::Archived)
            } else if dispatched {
                Some(dto::ReadOnlyReason::Subagent)
            } else if frozen_branch {
                Some(dto::ReadOnlyReason::FrozenBranch)
            } else {
                None
            },
            model_id,
            composer_references: Some(false),
            context_view: Some(false),
            file_browser: Some(true),
            file_transfers: Some(false),
            follow_ups: live.follow_ups.clone(),
            plan_mode: Some(options.plan_first),
            fast_mode: None,
            acp_agent_id: (!options.acp_agent.is_empty()).then(|| options.acp_agent.clone()),
            acp: None,
            acp_state: None,
            history_state: None,
            queue: Some(queue),
            request_id: turn.as_ref().map(|turn| turn.request_id.clone()),
            error,
            error_kind,
            stream_recovery,
            stream_recovered_after,
            review_transition_cursor: request
                .review_transition_rows
                .then_some(live.review_transitions.cursor()),
            approval_scopes: approvals
                .iter()
                .map(|a| (a.approval_id.clone(), vec![dto::ApprovalScope::Once]))
                .collect(),
            approvals,
            run_cards: runs
                .into_iter()
                .filter(|run| run.frame_id.as_deref() == Some(&request.session_id))
                .take(100)
                .map(|run| {
                    let background_requested = backgrounded.contains(&run.id);
                    let mut card: wisp_dto::RunRecord =
                        serde_json::from_value(serde_json::to_value(run)?)?;
                    card.background_requested = background_requested;
                    Ok(card)
                })
                .collect::<serde_json::Result<_>>()?,
            run_review_supported: Some(false),
        };
        Ok(Some(serde_json::to_value(snapshot)?))
    }

    pub async fn shutdown(&self) {
        self.0.remote.stop();
        self.0.channels.stop_all();
        self.0.device.stop().await;
        self.0.browser.stop();
        {
            let _admission = self.0.admission.write().await;
            self.0.shutting_down.store(true, Ordering::Relaxed);
            let _ = self.0.updates.cancel(self.0.updates.snapshot().operation);
            for session in self.0.sessions.lock().unwrap().values() {
                session.stop();
            }
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            self.0.turns.acquire_many(4),
        )
        .await;
        let runtimes: Vec<_> = self
            .0
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| s.runtime.lock().unwrap().clone())
            .collect();
        self.0.mcp_oauth.lock().await.cancel_all();
        self.0.mcp.close_all().await;
        for runtime in runtimes {
            runtime.shutdown_all().await;
        }
        // A method search under way resumes from its checkpoint later.
        if let Err(error) = self.0.store.pause_method_searches_for_shutdown().await {
            tracing::warn!(%error, "Could not pause method searches for shutdown");
        }
        self.0.terminals.stop_all();
    }
}

#[async_trait]
impl DirectRemoteHost for Server {
    fn name(&self) -> &str {
        "Wisp Server"
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }
    async fn dispatch(&self, request: RemoteRequest) -> Result<Value, String> {
        self.execute(request).await.map_err(|e| format!("{e:#}"))
    }
}
