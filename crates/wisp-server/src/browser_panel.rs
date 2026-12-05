//! External extension side-panel turns. The desktop chooses the project;
//! the extension can control only conversations this bridge created for it.
use super::*;
use crate::{channels::TurnOrigin, desktop::Remember, output::TurnEvent, Server};
use std::sync::atomic::AtomicBool;
use wisp_runs::browser::side_panel::{build_prompt, clip, session_title};

pub(super) struct Request {
    pub connection: u64,
    pub reply: mpsc::UnboundedSender<String>,
    pub message: Value,
}

#[derive(Clone)]
struct Binding {
    project: String,
    owner: String,
}

struct Active {
    session: String,
    project: String,
    owner: String,
    turn: String,
    cancelled: Arc<AtomicBool>,
    approvals: HashSet<String>,
}

#[derive(Default)]
pub(super) struct State {
    window: Mutex<Option<(String, Option<String>)>>,
    sessions: Mutex<HashMap<String, Binding>>,
    active: Mutex<HashMap<String, Active>>,
}

struct ActiveGuard<'a> {
    state: &'a State,
    id: String,
}
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.state.active.lock().unwrap().remove(&self.id);
    }
}

impl Server {
    /// Local window state, not a remotely callable command. Inactive windows
    /// may update their selection only while they still own the target.
    pub fn browser_panel_window(&self, window: &str, project: Option<String>, focused: bool) {
        let mut current = self.0.browser.panel.window.lock().unwrap();
        if focused || current.as_ref().is_some_and(|(owner, _)| owner == window) {
            *current = Some((window.into(), project));
        }
    }

    pub fn forget_browser_panel_window(&self, window: &str) {
        let mut current = self.0.browser.panel.window.lock().unwrap();
        if current.as_ref().is_some_and(|(owner, _)| owner == window) {
            *current = None;
        }
    }
}

fn send(request: &Request, message: Value) -> bool {
    request.reply.send(message.to_string()).is_ok()
}

fn identity(bridge: &Bridge, connection: u64) -> Result<String, String> {
    let state = bridge.state.lock().unwrap();
    if !state
        .link
        .as_ref()
        .is_some_and(|link| link.id == connection && link.protocol == REQUIRED_PROTOCOL)
    {
        return Err("The browser connection changed; ask again in the side panel".into());
    }
    Ok(format!(
        "{}:{}",
        bridge.lane,
        state
            .browser_instance
            .clone()
            .unwrap_or_else(|| format!("connection:{connection}"))
    ))
}

pub(super) fn start(server: &Server, bridge: &Arc<Bridge>) {
    *bridge.panel_host.lock().unwrap() = Arc::downgrade(&server.0);
    let (tx, mut rx) = mpsc::unbounded_channel::<Request>();
    *bridge.side_sink.lock().unwrap() = Some(tx);
    let server = Arc::downgrade(&server.0);
    let bridge = Arc::downgrade(bridge);
    tokio::spawn(async move {
        while let Some(request) = rx.recv().await {
            let (Some(server), Some(bridge)) = (server.upgrade(), bridge.upgrade()) else {
                break;
            };
            tokio::spawn(async move {
                let server = Server(server);
                if let Err(error) = handle(&server, &bridge, &request).await {
                    send(
                        &request,
                        json!({"type":"side_error","id":text(&request.message,"id"),"error":error}),
                    );
                }
            });
        }
    });
}

async fn handle(server: &Server, bridge: &Bridge, request: &Request) -> Result<(), String> {
    let owner = identity(bridge, request.connection)?;
    match text(&request.message, "type").as_str() {
        "side_ask" => {
            bridge.require_capability("side_panel_updates")?;
            ask(server, bridge, request, &owner).await
        }
        "side_stop" => {
            let session = text(&request.message, "session_id");
            let state = server.0.browser.panel.active.lock().unwrap();
            for active in state
                .values()
                .filter(|a| a.owner == owner && a.session == session)
            {
                active.cancelled.store(true, Ordering::Relaxed);
                server.session(&session).stop_turn(&active.turn);
            }
            Ok(())
        }
        "side_approval_response" => {
            let id = text(&request.message, "id");
            let approval = text(&request.message, "approval_id");
            let (project, session, turn) = {
                let active = server.0.browser.panel.active.lock().unwrap();
                let a = active
                    .get(&id)
                    .filter(|a| a.owner == owner && a.approvals.contains(&approval))
                    .ok_or("This approval does not belong to this side-panel turn")?;
                (a.project.clone(), a.session.clone(), a.turn.clone())
            };
            {
                let session = server.session(&session);
                let live = session.live.lock().unwrap();
                if !live.running || live.turn_id != turn {
                    return Err("This side-panel turn has ended".into());
                }
            }
            let approved = request.message.get("approved").and_then(Value::as_bool) == Some(true);
            let remember = if approved && text(&request.message, "scope") == "session" {
                Remember::Conversation
            } else {
                Remember::No
            };
            server
                .answer_approval(&project, &session, &approval, approved, remember)
                .await
                .map_err(|e| e.to_string())
        }
        _ => Ok(()),
    }
}

fn grant_page(
    server: &Server,
    bridge: &Bridge,
    request: &Request,
    owner: &str,
    session: &str,
    page: &Value,
) -> Result<(), String> {
    let id = page
        .get("tab_id")
        .and_then(Value::as_i64)
        .ok_or("The side panel did not identify its browser tab")?;
    let url = text(page, "url");
    // New chat may reuse a tab of this browser's earlier, idle side-panel
    // conversation. A regular desktop conversation's tabs stay private.
    let movable: HashSet<String> = {
        let busy: HashSet<String> = server
            .0
            .browser
            .panel
            .active
            .lock()
            .unwrap()
            .values()
            .filter(|active| active.session != session)
            .map(|active| active.session.clone())
            .collect();
        let bindings = server.0.browser.panel.sessions.lock().unwrap();
        bindings
            .iter()
            .filter(|(id, binding)| {
                binding.owner == owner
                    && !busy.contains(*id)
                    && !server.session(id).live.lock().unwrap().running
            })
            .map(|(id, _)| id.clone())
            .collect()
    };
    if identity(bridge, request.connection)? != owner {
        return Err("The browser instance changed; ask again".into());
    }
    let mut state = bridge.state.lock().unwrap();
    if !state
        .link
        .as_ref()
        .is_some_and(|link| link.id == request.connection)
        || format!(
            "{}:{}",
            bridge.lane,
            state
                .browser_instance
                .clone()
                .unwrap_or_else(|| format!("connection:{}", request.connection))
        ) != owner
    {
        return Err("The browser connection changed; ask again".into());
    }
    if !state.tabs.iter().any(|tab| tab.id == id && tab.url == url) {
        return Err("The browser tab navigated or closed; ask again after the page loads".into());
    }
    if state
        .owned
        .iter()
        .any(|(frame, tabs)| frame != session && tabs.contains(&id) && !movable.contains(frame))
    {
        return Err("This tab belongs to another conversation; use its conversation or a separate browser tab".into());
    }
    for (frame, tabs) in &mut state.owned {
        if frame != session {
            tabs.retain(|tab| *tab != id);
        }
    }
    state
        .selected
        .retain(|frame, tab| frame == session || *tab != id);
    let tabs = state.owned.entry(session.into()).or_default();
    if !tabs.contains(&id) {
        tabs.push(id);
    }
    state.selected.insert(session.into(), id);
    // This is a user-owned tab: no turn cleanup entry.
    Ok(())
}

async fn ask(
    server: &Server,
    bridge: &Bridge,
    request: &Request,
    owner: &str,
) -> Result<(), String> {
    let state = &server.0.browser.panel;
    let id = text(&request.message, "id");
    if id.is_empty() || id.len() > 256 {
        return Err("Invalid side-panel request id".into());
    }
    let question = text(&request.message, "question");
    if question.trim().is_empty() {
        return Err("The question is empty".into());
    }
    let page = request.message.get("page").cloned().unwrap_or(Value::Null);
    let url = text(&page, "url");
    let parsed = url::Url::parse(&url).map_err(|_| "The side panel needs an HTTP(S) page")?;
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("The side panel needs an HTTP(S) page without URL credentials".into());
    }
    let filters = browser_filters::load(&server.0.store).await;
    if let Some(rule) = filters.blocked(&url) {
        return Err(browser_filters::block_message(&url, rule));
    }
    let named = text(&request.message, "session_id");
    let binding = if named.is_empty() {
        let project = bridge.options.workspace_project.clone()
            .or_else(|| state.window.lock().unwrap().as_ref().and_then(|(_, p)| p.clone()))
            .filter(|p| !wisp_store::is_assistant_project_id(p))
            .ok_or("Open a project in GPUI first; new side-panel conversations use its most recently focused project window")?;
        Binding {
            project,
            owner: owner.into(),
        }
    } else {
        state
            .sessions
            .lock()
            .unwrap()
            .get(&named)
            .filter(|b| b.owner == owner)
            .cloned()
            .ok_or(
                "This conversation was not created by this browser side panel; start a new chat",
            )?
    };
    let root = server
        .project_root(&binding.project)
        .await
        .map_err(|e| e.to_string())?;
    let session = if named.is_empty() {
        let session = server
            .create_conversation_with_permissions(&binding.project, false)
            .await
            .map_err(|e| e.to_string())?;
        server
            .0
            .store
            .rename_session(&session, &binding.project, &session_title(&question, &page))
            .await
            .map_err(|e| e.to_string())?;
        state
            .sessions
            .lock()
            .unwrap()
            .insert(session.clone(), binding.clone());
        session
    } else {
        server
            .own_conversation(&binding.project, &named)
            .await
            .map_err(|e| e.to_string())?;
        named
    };
    let turn = uuid::Uuid::new_v4().to_string();
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut active = state.active.lock().unwrap();
        if active.contains_key(&id) || active.values().any(|a| a.session == session) {
            return Err("This side-panel request or conversation is already running".into());
        }
        active.insert(
            id.clone(),
            Active {
                session: session.clone(),
                project: binding.project.clone(),
                owner: owner.into(),
                turn: turn.clone(),
                cancelled: cancelled.clone(),
                approvals: HashSet::new(),
            },
        );
    }
    let _active = ActiveGuard {
        state,
        id: id.clone(),
    };
    grant_page(server, bridge, request, owner, &session, &page)?;
    let live = server.session(&session);
    let (_observer, mut events) = live.observe_turn(&turn);
    if !send(
        request,
        json!({"type":"side_started","id":id,"session_id":session}),
    ) {
        return Ok(());
    }
    server
        .start_turn(
            &binding.project,
            &root,
            wisp_dto::native_conversations::SendRequest {
                session_id: session.clone(),
                request_id: turn.clone(),
                message: if bridge.options.workspace_project.is_some() {
                    format!("{}\n\nBrowser environment: this project's isolated workspace. Use session=\"workspace\" for browser tools on this page.", build_prompt(&question, &page))
                } else { build_prompt(&question, &page) },
                resume: false,
                resume_after: None,
                attachments: vec![],
                references: vec![],
                acp_agent_id: None,
            },
            TurnOrigin::BrowserPanel,
        )
        .await
        .map_err(|e| e.to_string())?;
    if cancelled.load(Ordering::Relaxed) {
        live.stop_turn(&turn);
    }
    let mut streamed = String::new();
    let mut answer = String::new();
    loop {
        let event = tokio::select! {
            event = events.recv() => match event { Some(event) => event, None => break },
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if identity(bridge, request.connection).as_deref() != Ok(owner) { break; }
                continue;
            },
        };
        if identity(bridge, request.connection).as_deref() != Ok(owner) {
            break;
        }
        let value = match event {
            TurnEvent::Text(delta) => {
                streamed.push_str(&delta);
                json!({"type":"side_delta","id":id,"text":delta})
            }
            TurnEvent::Rewind(discarded) => {
                streamed.truncate(wisp_core::kept_draft_len(&streamed, discarded));
                json!({"type":"side_replace","id":id,"text":streamed})
            }
            TurnEvent::ToolStarted(name) => {
                if !streamed.is_empty() && !streamed.ends_with('\n') {
                    streamed.push_str("\n\n");
                }
                json!({"type":"side_tool","id":id,"name":name,"state":"started"})
            }
            TurnEvent::ToolFinished(name, ok) => {
                json!({"type":"side_tool","id":id,"name":name,"state":"finished","ok":ok})
            }
            TurnEvent::Approval(approval) => {
                if let Some(active) = state.active.lock().unwrap().get_mut(&id) {
                    active.approvals.insert(approval.approval_id.clone());
                }
                json!({"type":"side_approval","id":id,"approval_id":approval.approval_id,"tool":approval.tool,
                    "message":clip(&approval.message,4000),"preview":clip(&approval.preview,4000),
                    "session_scope":!approval.tool.is_empty() && approval.message == crate::output::tool_question(&approval.tool)})
            }
            TurnEvent::Answer(text) => {
                answer = text;
                continue;
            }
            TurnEvent::Finished(error) => {
                let stopped =
                    cancelled.load(Ordering::Relaxed) || live.cancel.load(Ordering::Relaxed);
                if let Some(error) = error.filter(|_| !stopped) {
                    return Err(error);
                }
                send(
                    request,
                    json!({"type":"side_done","id":id,"session_id":session,"answer":answer,"stopped":stopped}),
                );
                break;
            }
        };
        if !send(request, value) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "browser_panel_tests.rs"]
mod tests;
