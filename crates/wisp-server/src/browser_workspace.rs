//! Project-owned external browser processes. Each has its own bridge, profile,
//! connection token and tab scope; tool arguments can only request `workspace`.
use super::*;
use shared::workspace::{self as platform, WorkspaceIdentity};
use std::process::Child;

const MAX_WORKSPACES: usize = 3;
const CONNECT_WAIT: Duration = Duration::from_secs(20);

trait Process: Send {
    fn running(&mut self) -> bool;
    fn stop(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    struct FakeProcess {
        running: Arc<AtomicBool>,
        stopped: Arc<AtomicUsize>,
    }
    impl Process for FakeProcess {
        fn running(&mut self) -> bool {
            self.running.load(Ordering::Relaxed)
        }
        fn stop(&mut self) {
            self.running.store(false, Ordering::Relaxed);
            self.stopped.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn process() -> (Box<dyn Process>, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let running = Arc::new(AtomicBool::new(true));
        let stopped = Arc::new(AtomicUsize::new(0));
        (
            Box::new(FakeProcess {
                running: running.clone(),
                stopped: stopped.clone(),
            }),
            running,
            stopped,
        )
    }
    type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;
    async fn connect(url: &str) -> Result<Socket, String> {
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", EXTENSION_ORIGIN.parse().unwrap());
        tokio_tungstenite::connect_async(request)
            .await
            .map(|(socket, _)| socket)
            .map_err(|e| e.to_string())
    }
    async fn hello(socket: &mut Socket) {
        socket.send(Message::Text(json!({"type":"ext_ready", "protocol_version":2,
            "extension_version":"0.5.1", "browser_instance":"same-id-in-every-profile",
            "tabs":[], "tab_ids":[], "capabilities":["tab_scope","side_panel","side_panel_updates"]
        }).to_string().into())).await.unwrap();
    }
    async fn parent() -> (Arc<Bridge>, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let bridge = Bridge::start_with(
            "127.0.0.1:0",
            Options {
                workspace_root: Some(temp.path().to_path_buf()),
                extension: ExtensionDirs {
                    bundled: Some(
                        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../browser-extension"),
                    ),
                    managed: None,
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
        (bridge, temp)
    }
    async fn start_fake(
        bridge: &Arc<Bridge>,
        id: &str,
    ) -> (WorkspaceIdentity, Socket, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let (child, running, stopped) = process();
        let (tx, rx) = oneshot::channel();
        let start = {
            let (bridge, id) = (bridge.clone(), id.to_owned());
            tokio::spawn(async move {
                bridge
                    .start_workspace_with(&id, Duration::from_secs(5), move |identity| {
                        tx.send(identity.clone()).unwrap();
                        Ok(child)
                    })
                    .await
            })
        };
        let identity = rx.await.unwrap();
        let mut socket = connect(&identity.endpoint).await.unwrap();
        hello(&mut socket).await;
        assert_eq!(start.await.unwrap().unwrap()["connected"], true);
        (identity, socket, running, stopped)
    }

    struct Env {
        project: Option<String>,
        frame: String,
    }
    impl Env {
        fn new(project: &str) -> Self {
            Self {
                project: Some(project.into()),
                frame: format!("frame-{project}"),
            }
        }
    }
    #[async_trait]
    impl ToolEnv for Env {
        fn project_root(&self) -> &std::path::Path {
            std::path::Path::new(".")
        }
        fn project_id(&self) -> Option<&str> {
            self.project.as_deref()
        }
        fn frame_id(&self) -> Option<&str> {
            Some(&self.frame)
        }
        fn turn_id(&self) -> Option<&str> {
            Some("one-turn")
        }
        async fn confirm(&self, _: &str) -> bool {
            false
        }
        async fn emit(&self, _: wisp_tools::ToolEvent) {}
    }

    #[tokio::test]
    async fn workspace_routes_tabs_by_project_and_rejects_lane_injection() {
        let (bridge, _temp) = parent().await;
        let (a, _socket_a, _, _) = start_fake(&bridge, "a").await;
        let (b, _socket_b, _, _) = start_fake(&bridge, "b").await;
        let child_a = bridge.on_lane(&a.lane).unwrap();
        let child_b = bridge.on_lane(&b.lane).unwrap();
        let (env_a, env_b) = (Env::new("a"), Env::new("b"));
        child_a.adopt(
            &env_a.frame,
            "one-turn",
            &[(7, Some(&json!({"id":7,"url":"https://a.example"})))],
        );
        child_b.adopt(
            &env_b.frame,
            "one-turn",
            &[(7, Some(&json!({"id":7,"url":"https://b.example"})))],
        );
        bridge.adopt(
            &env_a.frame,
            "one-turn",
            &[(7, Some(&json!({"id":7,"url":"https://shared.example"})))],
        );
        let tool = WebScanTool {
            bridge: bridge.clone(),
        };
        for (env, expected) in [(&env_a, "https://a.example"), (&env_b, "https://b.example")] {
            let result = tool
                .run(&json!({"session":"workspace","tabs_only":true}), env)
                .await;
            assert!(result.success, "{}", result.content);
            let value: Value = serde_json::from_str(&result.content).unwrap();
            assert_eq!(value["tabs"][0]["url"], expected);
        }
        let shared = tool.run(&json!({"tabs_only":true}), &env_a).await;
        assert!(shared.content.contains("shared.example"));
        assert!(child_a.owned_tabs(&env_b.frame)["tabs"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(bridge.for_tool(&json!({"session":a.lane}), &env_b).is_err());
        assert!(bridge.for_tool(&json!({"session":7}), &env_b).is_err());
        assert!(bridge
            .for_tool(&json!({"session":"workspace"}), &Env::new("unknown"))
            .is_err());
        let no_project = Env {
            project: None,
            frame: "frame".into(),
        };
        assert!(bridge
            .for_tool(&json!({"session":"workspace"}), &no_project)
            .is_err());
        let TabCleanup::Prompt(prompt_a) = child_a.complete_turn("one-turn").await else {
            panic!()
        };
        let TabCleanup::Prompt(prompt_b) = child_b.complete_turn("one-turn").await else {
            panic!()
        };
        assert_eq!(prompt_a.tabs[0].session, a.lane);
        assert_eq!(prompt_b.tabs[0].session, b.lane);
        bridge.stop();
        assert!(bridge.for_tool(&json!({}), &env_a).is_err());
    }

    #[tokio::test]
    async fn workspace_rejects_wrong_socket_token_and_requires_ready_handshake() {
        let (bridge, _temp) = parent().await;
        let (process, _, stopped) = process();
        let (tx, rx) = oneshot::channel();
        let start = {
            let bridge = bridge.clone();
            tokio::spawn(async move {
                bridge
                    .start_workspace_with("a", Duration::from_secs(5), move |identity| {
                        tx.send(identity.clone()).unwrap();
                        Ok(process)
                    })
                    .await
            })
        };
        let identity = rx.await.unwrap();
        let bad = identity
            .endpoint
            .replace(&identity.connection_path, "/wrong");
        assert!(connect(&bad).await.is_err());
        let mut socket = connect(&identity.endpoint).await.unwrap();
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(
            !start.is_finished(),
            "opening the socket alone cannot complete startup"
        );
        hello(&mut socket).await;
        assert!(start.await.unwrap().is_ok());
        bridge.stop();
        assert_eq!(stopped.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn workspace_failure_timeout_cancellation_and_switch_off_reap_the_child() {
        let (bridge, _temp) = parent().await;
        assert!(bridge
            .start_workspace_with("fail", Duration::ZERO, |_| Err("failed launch".into()))
            .await
            .unwrap_err()
            .contains("failed launch"));
        let (child, _, stopped) = process();
        assert!(bridge
            .start_workspace_with("timeout", Duration::ZERO, |_| Ok(child))
            .await
            .unwrap_err()
            .contains("did not connect"));
        assert_eq!(stopped.load(Ordering::Relaxed), 1);
        let (child, _, stopped) = process();
        let (tx, rx) = oneshot::channel();
        let start = {
            let bridge = bridge.clone();
            tokio::spawn(async move {
                bridge
                    .start_workspace_with("cancel", Duration::from_secs(30), move |identity| {
                        tx.send(identity.clone()).unwrap();
                        Ok(child)
                    })
                    .await
            })
        };
        let identity = rx.await.unwrap();
        start.abort();
        assert!(start.await.unwrap_err().is_cancelled());
        assert_eq!(stopped.load(Ordering::Relaxed), 1);
        assert!(bridge.workspaces.lock().unwrap().is_empty());
        assert!(connect(&identity.endpoint).await.is_err());
        let (child, _, stopped) = process();
        let off = bridge.clone();
        assert!(bridge
            .start_workspace_with("off", Duration::ZERO, |_| {
                off.stop();
                Ok(child)
            })
            .await
            .is_err());
        assert_eq!(stopped.load(Ordering::Relaxed), 1);
        assert!(bridge.workspaces.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn workspace_stop_releases_requests_preserves_profile_and_rejects_old_lane() {
        let (bridge, _temp) = parent().await;
        let (a, mut socket_a, _, stopped) = start_fake(&bridge, "a").await;
        let (b, _socket_b, _, b_stopped) = start_fake(&bridge, "b").await;
        std::fs::create_dir_all(&a.profile).unwrap();
        std::fs::write(a.profile.join("preferences-fixture"), "keep").unwrap();
        let child = bridge.on_lane(&a.lane).unwrap();
        child.adopt("a", "turn", &[(9, None)]);
        let request = tokio::spawn(async move {
            child
                .request(None, "pending", Duration::from_secs(60))
                .await
        });
        socket_a.next().await.unwrap().unwrap();
        bridge.stop_workspace(&Env::new("a")).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(1), request)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert_eq!(stopped.load(Ordering::Relaxed), 1);
        assert_eq!(b_stopped.load(Ordering::Relaxed), 0);
        assert!(bridge.on_lane(&b.lane).unwrap().status().connected);
        assert_eq!(
            std::fs::read_to_string(a.profile.join("preferences-fixture")).unwrap(),
            "keep"
        );
        let (again, _new_socket, _, _) = start_fake(&bridge, "a").await;
        assert_eq!(a.profile, again.profile);
        assert_ne!(a.lane, again.lane);
        assert!(bridge.on_lane(&a.lane).is_err());
        assert!(!bridge.on_lane(&again.lane).unwrap().owns("a", 9));
        bridge.stop();
    }

    #[tokio::test]
    async fn workspace_limit_deduplicates_starts_and_reaps_exited_processes() {
        let (bridge, _temp) = parent().await;
        let (a, _sa, _, _) = start_fake(&bridge, "a").await;
        let (_b, _sb, b_running, b_stopped) = start_fake(&bridge, "b").await;
        let (_c, _sc, _, _) = start_fake(&bridge, "c").await;
        let again = bridge
            .start_workspace_with("a", Duration::ZERO, |_| {
                panic!("must reuse the running browser")
            })
            .await
            .unwrap();
        assert_eq!(again["lane"], a.lane);
        assert!(bridge
            .start_workspace_with("d", Duration::ZERO, |_| panic!(
                "capacity checked before launch"
            ))
            .await
            .unwrap_err()
            .contains("limit"));
        b_running.store(false, Ordering::Relaxed);
        let (_d, _sd, _, _) = start_fake(&bridge, "d").await;
        assert_eq!(b_stopped.load(Ordering::Relaxed), 1);
        assert_eq!(bridge.workspaces.lock().unwrap().len(), 3);
        bridge.stop();
    }

    #[tokio::test]
    async fn workspace_panel_and_cleanup_stay_with_their_project_and_browser() {
        let temp = tempfile::tempdir().unwrap();
        let server = crate::Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        server.0.browser.listen_on("127.0.0.1:0");
        server.set_browser_enabled(true).await.unwrap();
        server.browser_panel_window("home", None, true);
        let bridge = server.0.browser.bridge().unwrap();
        let (identity, mut socket, _, _) = start_fake(&bridge, crate::PROJECT).await;
        let child = bridge.on_lane(&identity.lane).unwrap();
        let page = json!({"id":7,"url":"https://example.org/paper","title":"Paper"});
        socket.send(Message::Text(json!({"type":"ext_ready", "protocol_version":2,
            "extension_version":"0.5.1", "browser_instance":"same-id-in-every-profile",
            "tabs":[page], "tab_ids":[7], "capabilities":["tab_scope","side_panel","side_panel_updates"]
        }).to_string().into())).await.unwrap();
        socket.send(Message::Text(json!({"type":"side_ask","id":"workspace-question",
            "question":"Summarize this page", "page":{"tab_id":7,"url":"https://example.org/paper","text":"Evidence"}
        }).to_string().into())).await.unwrap();
        let session = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
                    let event: Value = serde_json::from_str(&text).unwrap();
                    assert_ne!(event["type"], "side_error", "{event}");
                    if event["type"] == "side_done" {
                        break event["session_id"].as_str().unwrap().to_owned();
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            server
                .0
                .store
                .frame_project_id(&session)
                .await
                .unwrap()
                .as_deref(),
            Some(crate::PROJECT)
        );
        assert!(child.owns(&session, 7));
        assert!(!bridge.owns(&session, 7));
        assert!(server
            .0
            .store
            .load_messages(&session)
            .await
            .unwrap()
            .iter()
            .any(|m| m.content.as_text().contains("session=\"workspace\"")));

        // Even identical browser-instance strings in different profiles cannot
        // continue the other environment's side-panel conversation.
        let mut shared = connect(&format!("ws://{}", bridge.addr())).await.unwrap();
        hello(&mut shared).await;
        shared
            .send(Message::Text(
                json!({"type":"side_ask","id":"wrong-browser", "session_id":session,
                    "question":"continue", "page":{"url":"https://example.org/paper"}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(5), shared.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(event.to_text().unwrap()).unwrap();
        assert_eq!(event["type"], "side_error");

        bridge.adopt(&session, "cleanup-turn", &[(7, Some(&page))]);
        child.adopt(&session, "cleanup-turn", &[(7, Some(&page))]);
        bridge.complete_turn("cleanup-turn").await;
        child.complete_turn("cleanup-turn").await;
        let alerts = server.browser_alerts(crate::PROJECT).await.unwrap();
        assert_eq!(alerts.cleanups.len(), 1);
        assert_eq!(alerts.cleanups[0].tabs.len(), 2);
        let selected: Vec<_> = alerts.cleanups[0]
            .tabs
            .iter()
            .filter(|t| t.session == identity.lane)
            .cloned()
            .collect();
        let closing = {
            let server = server.clone();
            tokio::spawn(async move {
                server
                    .confirm_browser_tab_cleanup("cleanup-turn", selected)
                    .await
            })
        };
        let request = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let request: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
        socket
            .send(Message::Text(
                json!({"type":"result", "id":request["id"],"result":{"closed":[7]}})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        assert_eq!(closing.await.unwrap().unwrap(), vec![7]);
        assert!(bridge.owns(&session, 7));
        assert!(!child.owns(&session, 7));
        assert!(server
            .browser_alerts(crate::PROJECT)
            .await
            .unwrap()
            .cleanups
            .is_empty());
        server.shutdown().await;
    }
}
impl Process for Child {
    fn running(&mut self) -> bool {
        matches!(self.try_wait(), Ok(None))
    }
    fn stop(&mut self) {
        if self.running() {
            #[cfg(windows)]
            platform::terminate(self.id());
            let _ = self.kill();
            let _ = self.wait();
        }
    }
}

pub(super) struct ProjectWorkspace {
    identity: WorkspaceIdentity,
    bridge: Arc<Bridge>,
    process: Box<dyn Process>,
}
impl Drop for ProjectWorkspace {
    fn drop(&mut self) {
        self.bridge.stop();
        self.process.stop();
    }
}

/// Before startup is acknowledged, dropping the tool future must stop the
/// child and listener too. Once ready, the project manager owns their lifetime.
struct Starting<'a> {
    parent: &'a Bridge,
    project: &'a str,
    ready: bool,
}
impl Drop for Starting<'_> {
    fn drop(&mut self) {
        if !self.ready {
            self.parent.workspaces.lock().unwrap().remove(self.project);
        }
    }
}

fn project(env: &dyn ToolEnv) -> Result<&str, String> {
    env.project_id()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "A workspace browser requires a current project".into())
}

impl Bridge {
    pub(super) fn for_tool(
        self: &Arc<Self>,
        args: &Value,
        env: &dyn ToolEnv,
    ) -> Result<Arc<Self>, String> {
        if *self.shutdown.borrow() {
            return Err("The browser bridge is switched off".into());
        }
        match args.get("session").filter(|v| !v.is_null()) {
            None => Ok(self.clone()),
            Some(Value::String(s)) if s == LANE => Ok(self.clone()),
            Some(Value::String(s)) if s == "workspace" => {
                let id = project(env)?;
                self.workspaces.lock().unwrap().get(id)
                    .map(|workspace| workspace.bridge.clone())
                    .ok_or_else(|| "This project has no workspace browser; call browser_setup with action=start_workspace after the user requests isolation".into())
            }
            _ => Err("session must be shared or workspace".into()),
        }
    }

    pub(super) fn all_bridges(self: &Arc<Self>) -> Vec<Arc<Self>> {
        let mut bridges = vec![self.clone()];
        bridges.extend(
            self.workspaces
                .lock()
                .unwrap()
                .values()
                .map(|w| w.bridge.clone()),
        );
        bridges
    }

    pub(super) fn on_lane(self: &Arc<Self>, lane: &str) -> Result<Arc<Self>, String> {
        self.all_bridges()
            .into_iter()
            .find(|b| b.lane == lane)
            .ok_or_else(|| {
                "This browser environment was stopped or restarted; refresh its tabs".into()
            })
    }

    pub(super) fn workspace_status(&self, project: Option<&str>) -> Value {
        let mut workspaces = self.workspaces.lock().unwrap();
        let Some(workspace) = project.and_then(|p| workspaces.get_mut(p)) else {
            return json!({"session":"workspace", "project_id":project,
                "connected":false, "process_running":false, "workspace_limit":MAX_WORKSPACES});
        };
        let running = workspace.process.running();
        let status = workspace.bridge.status();
        json!({"session":"workspace", "project_id":project,
            "lane":workspace.identity.lane, "connected":status.connected,
            "live_retrieval":status.connected && !status.paused && !status.update_required,
            "process_running":running, "paused_by_user":status.paused,
            "profile_dir":workspace.identity.profile, "extension_dir":workspace.identity.extension,
            "workspace_limit":MAX_WORKSPACES})
    }

    pub(super) async fn start_workspace(
        self: &Arc<Self>,
        env: &dyn ToolEnv,
    ) -> Result<Value, String> {
        let id = project(env)?;
        // Tests must inject a fake process; this entry point never starts one
        // from a Rust test, even if a machine happens to have Chrome installed.
        if cfg!(test) {
            return Err("Tests must inject a workspace browser process".into());
        }
        let browser = platform::resolve_browser()?;
        self.start_workspace_with(id, CONNECT_WAIT, |identity| {
            platform::launch_browser(&browser, &identity.profile, &identity.extension)
                .map(|child| Box::new(child) as Box<dyn Process>)
        })
        .await
        .map_err(|error| {
            if error == "workspace extension did not connect" {
                platform::extension_blocked_message(
                    &browser,
                    &self.options.extension.prepared_path().unwrap_or_default(),
                    "the project's private loopback endpoint",
                    CONNECT_WAIT,
                )
            } else {
                error
            }
        })
    }

    async fn start_workspace_with<F>(
        self: &Arc<Self>,
        id: &str,
        wait: Duration,
        launch: F,
    ) -> Result<Value, String>
    where
        F: FnOnce(&WorkspaceIdentity) -> Result<Box<dyn Process>, String>,
    {
        let _one = self.workspace_lifecycle.lock().await;
        if *self.shutdown.borrow() {
            return Err("The browser bridge is switched off".into());
        }
        {
            let mut workspaces = self.workspaces.lock().unwrap();
            if workspaces.get_mut(id).is_some_and(|w| w.process.running()) {
                drop(workspaces);
                return Ok(self.workspace_status(Some(id)));
            }
            // Reap exited children before enforcing the live-browser cap.
            workspaces.retain(|_, w| w.process.running());
            if workspaces.len() >= MAX_WORKSPACES {
                return Err(format!("Workspace browser limit ({MAX_WORKSPACES}) reached; stop an idle project's workspace first"));
            }
        }
        let root = self
            .options
            .workspace_root
            .as_deref()
            .ok_or("Workspace browser storage is unavailable")?;
        let source = self
            .options
            .extension
            .prepared_path()
            .ok_or("The bundled browser extension is unavailable")?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let identity = WorkspaceIdentity::new(
            root,
            id,
            listener.local_addr().map_err(|e| e.to_string())?.port(),
        );
        platform::materialize_extension(
            std::path::Path::new(&source),
            &identity.extension,
            &identity.lane,
            &identity.endpoint,
        )?;
        // No await between acquiring a child and storing it in its RAII owner.
        let bridge = Bridge::from_listener(
            listener,
            Options {
                store: self.options.store.clone(),
                extension: ExtensionDirs {
                    bundled: Some(identity.extension.clone()),
                    managed: None,
                },
                lane: identity.lane.clone(),
                connection_path: Some(identity.connection_path.clone()),
                workspace_project: Some(id.into()),
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
        let process = match launch(&identity) {
            Ok(process) => process,
            Err(error) => {
                bridge.stop();
                return Err(error);
            }
        };
        {
            let mut workspaces = self.workspaces.lock().unwrap();
            let workspace = ProjectWorkspace {
                identity,
                bridge: bridge.clone(),
                process,
            };
            if *self.shutdown.borrow() {
                drop(workspace);
                return Err("The browser bridge was switched off during startup".into());
            }
            if let Some(host) = self.panel_host.lock().unwrap().upgrade() {
                panel::start(&crate::Server(host), &bridge);
            }
            workspaces.insert(id.into(), workspace);
        }
        let mut starting = Starting {
            parent: self,
            project: id,
            ready: false,
        };
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let connected = {
                let state = bridge.state.lock().unwrap();
                state.link.as_ref().is_some_and(|link| {
                    link.protocol == REQUIRED_PROTOCOL
                        && !link.paused
                        && !shared::extension_requires_update(
                            link.protocol,
                            &link.capabilities,
                            &link.version,
                            bridge.bundled_version.as_deref(),
                        )
                })
            };
            if connected {
                starting.ready = true;
                return Ok(self.workspace_status(Some(id)));
            }
            if *self.shutdown.borrow() || tokio::time::Instant::now() >= deadline {
                return Err("workspace extension did not connect".into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub(super) async fn stop_workspace(&self, env: &dyn ToolEnv) -> Result<Value, String> {
        let id = project(env)?;
        let _one = self.workspace_lifecycle.lock().await;
        self.workspaces.lock().unwrap().remove(id);
        Ok(self.workspace_status(Some(id)))
    }
}
