//! A conversation's interpreters from the window, a port of the WebView's
//! runtime cards (`src-tauri/src/runtime_commands.rs`): start one, see the
//! variables it holds, restart it, and run code in it from a console with
//! its printed output and plots. They are the same interpreters the
//! model's `python` and `r` tools use in that conversation, keyed the same
//! way, so what one defines the other sees. They start on this computer
//! or, from a host's card, on a saved SSH host.

use anyhow::{bail, ensure, Context as _, Result};
use wisp_runtime::{RuntimeEvent, RuntimeInfo, RuntimeKey, RuntimeManager, LOCAL_CONTEXT_ID};

use crate::desktop::RuntimeLanguage;
use crate::Server;
use wisp_dto::native_runtimes::{ListedRuntime, RuntimeControl, RuntimeHandle, RuntimeInventory};

/// Native managers belong to conversations (their worker keys use working
/// folders), so visibility follows the durable owner rather than the key's
/// scope-shared defaults. Match the legacy desktop's runtime_visible rule.
fn runtime_owner_visible(
    viewer: &wisp_store::StateScope,
    frame: &str,
    owner: &wisp_store::StateScope,
    owner_frame: &str,
) -> bool {
    match viewer {
        wisp_store::StateScope::Mainline { project_id } => {
            matches!(owner, wisp_store::StateScope::Mainline { project_id: other } if other != project_id || owner_frame == frame)
        }
        wisp_store::StateScope::Exploration { .. } => viewer == owner && owner_frame == frame,
    }
}

pub use wisp_runtime::{RuntimeObject, RuntimeObjectList};

/// What running code in an interpreter printed, and the plots it drew as
/// PNG bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeOutput {
    pub text: String,
    pub plots: Vec<Vec<u8>>,
}

impl Server {
    /// List the open conversation plus other projects' mainline workers in
    /// this environment. Reading never creates a manager or launches/probes.
    pub async fn runtime_inventory(
        &self,
        project: &str,
        frame: &str,
        context: &str,
    ) -> Result<RuntimeInventory> {
        self.own_conversation(project, frame).await?;
        let viewer = self
            .0
            .store
            .frame_state_scope(frame)
            .await?
            .context("Conversation no longer exists")?;
        let managers: Vec<_> = self
            .0
            .sessions
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(frame, session)| {
                session
                    .runtime
                    .lock()
                    .unwrap()
                    .clone()
                    .map(|manager| (frame.clone(), manager))
            })
            .collect();
        let mut rows = Vec::new();
        for (owner_frame, manager) in managers {
            let Some(scope) = self.0.store.frame_state_scope(&owner_frame).await? else {
                continue;
            };
            if !runtime_owner_visible(&viewer, frame, &scope, &owner_frame) {
                continue;
            }
            let Some((name, _)) = self.0.store.get_project(scope.project_id()).await? else {
                continue;
            };
            let title = self
                .0
                .store
                .session_title(&owner_frame)
                .await?
                .unwrap_or_default();
            for runtime in manager
                .list()
                .into_iter()
                .filter(|info| info.key.context_id == context)
            {
                rows.push(ListedRuntime {
                    handle: RuntimeHandle {
                        project_id: scope.project_id().into(),
                        session_id: owner_frame.clone(),
                        scope_key: scope.scope_key().into(),
                        context_id: context.into(),
                        runtime_id: runtime.runtime_id.clone(),
                        generation: runtime.generation,
                    },
                    project_name: name.clone(),
                    session_title: title.clone(),
                    runtime: serde_json::from_value(serde_json::to_value(runtime)?)?,
                });
            }
        }
        rows.sort_by(|a, b| {
            (
                &a.project_name,
                &a.handle.project_id,
                &a.session_title,
                &a.handle.session_id,
                &a.runtime.key.language,
                &a.handle.runtime_id,
            )
                .cmp(&(
                    &b.project_name,
                    &b.handle.project_id,
                    &b.session_title,
                    &b.handle.session_id,
                    &b.runtime.key.language,
                    &b.handle.runtime_id,
                ))
        });
        Ok(RuntimeInventory {
            availability: self.runtime_availability(context).await?,
            runtimes: rows,
        })
    }

    /// Revalidate a card against both owners before acting. Hold project
    /// activity through the operation so moving/deleting/promoting cannot
    /// change that ownership while it waits for a worker.
    async fn listed_runtime(
        &self,
        project: &str,
        frame: &str,
        handle: &RuntimeHandle,
    ) -> Result<(
        RuntimeManager,
        RuntimeInfo,
        Vec<tokio::sync::OwnedRwLockReadGuard<()>>,
    )> {
        let mut guards = Vec::new();
        for project in [project, handle.project_id.as_str()] {
            guards.push(self.0.project_locks.project(project).try_read_owned().map_err(|_| anyhow::anyhow!("This project is busy. Try again when the current project operation finishes."))?);
        }
        self.own_conversation(project, frame).await?;
        self.own_conversation(&handle.project_id, &handle.session_id)
            .await?;
        let viewer = self
            .0
            .store
            .frame_state_scope(frame)
            .await?
            .context("Conversation no longer exists")?;
        let owner = self
            .0
            .store
            .frame_state_scope(&handle.session_id)
            .await?
            .context("Conversation no longer exists")?;
        ensure!(
            owner.scope_key() == handle.scope_key
                && runtime_owner_visible(&viewer, frame, &owner, &handle.session_id),
            "That interpreter is outside this conversation's visible scope"
        );
        let manager = self
            .0
            .sessions
            .lock()
            .unwrap()
            .get(&handle.session_id)
            .and_then(|session| session.runtime.lock().unwrap().clone())
            .context("That interpreter is no longer there")?;
        let runtime = manager
            .list()
            .into_iter()
            .find(|info| {
                info.runtime_id == handle.runtime_id
                    && info.generation == handle.generation
                    && info.key.context_id == handle.context_id
            })
            .context("That interpreter changed or is no longer there; refresh the runtime list")?;
        Ok((manager, runtime, guards))
    }

    pub async fn inspect_listed_runtime(
        &self,
        project: &str,
        frame: &str,
        handle: &RuntimeHandle,
    ) -> Result<wisp_dto::RuntimeObjectList> {
        let _work = self.track_desktop_work().await?;
        // Inspection can wait behind a long-running execution. Do not hold
        // the conversation's accept lock: Stop must still be able to cancel it.
        let (manager, _, _guards) = self.listed_runtime(project, frame, handle).await?;
        let objects = manager
            .inspect_instance(&handle.runtime_id, handle.generation)
            .await?;
        Ok(serde_json::from_value(serde_json::to_value(objects)?)?)
    }

    pub async fn control_listed_runtime(
        &self,
        project: &str,
        frame: &str,
        handle: &RuntimeHandle,
        control: RuntimeControl,
    ) -> Result<()> {
        let session = self
            .0
            .sessions
            .lock()
            .unwrap()
            .get(&handle.session_id)
            .cloned()
            .context("That interpreter is no longer there")?;
        let _accept = session.accept.lock().await;
        let _admission = self.0.admission.read().await;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Host is shutting down"
        );
        let (manager, _, _guards) = self.listed_runtime(project, frame, handle).await?;
        match control {
            RuntimeControl::Stop => {
                manager
                    .stop_instance(&handle.runtime_id, handle.generation)
                    .await?;
            }
            RuntimeControl::Dismiss => {
                manager.dismiss_dead(&handle.runtime_id)?;
            }
            RuntimeControl::Restart => {
                ensure!(!self.archived(&handle.session_id).await?, "This conversation's research is archived and it is read-only; continue in a new conversation");
                self.ensure_not_frozen_branch(&handle.session_id).await?;
                self.check_runnable(&handle.session_id, &handle.context_id, "")
                    .await?;
                let (working, scope) = crate::explorations::service::working_project_in(
                    &self.0.store,
                    &self.0.config.data,
                    &handle.session_id,
                )
                .await
                .map_err(anyhow::Error::msg)?;
                let root = if matches!(scope, wisp_store::StateScope::Exploration { .. }) {
                    working.root
                } else {
                    self.project_root(&handle.project_id).await?.into()
                };
                manager
                    .restart_instance(&handle.runtime_id, handle.generation, root)
                    .await?;
            }
        }
        Ok(())
    }

    /// The conversation's interpreters and the folder they work in: the
    /// exploration's own copy for an exploration's conversation.
    async fn conversation_runtimes(
        &self,
        project: &str,
        session: &str,
    ) -> Result<(RuntimeManager, String)> {
        self.own_conversation(project, session).await?;
        let (working, scope) = crate::explorations::service::working_project_in(
            &self.0.store,
            &self.0.config.data,
            session,
        )
        .await
        .map_err(anyhow::Error::msg)?;
        let root = match scope {
            wisp_store::StateScope::Exploration { .. } => {
                working.root.to_string_lossy().into_owned()
            }
            _ => self.project_root(project).await?,
        };
        let manager = crate::runtime::session_runtimes(
            &self.0.config,
            &self.0.store,
            self.0.runs.runner(),
            &self.session(session),
            self.service_keys().await,
        );
        Ok((manager, root))
    }

    async fn conversation_runtime(
        &self,
        project: &str,
        session: &str,
        id: &str,
    ) -> Result<(RuntimeManager, RuntimeInfo, String)> {
        let (manager, root) = self.conversation_runtimes(project, session).await?;
        let info = manager
            .list()
            .into_iter()
            .find(|info| info.runtime_id == id)
            .context("That interpreter is no longer there")?;
        Ok((manager, info, root))
    }

    /// Starts the conversation's Python or R on this computer, the one the
    /// model's tool would use, unless it is already there.
    pub async fn start_runtime(
        &self,
        project: &str,
        session: &str,
        language: RuntimeLanguage,
    ) -> Result<String> {
        self.start_runtime_in(project, session, LOCAL_CONTEXT_ID, language)
            .await
    }

    /// Starts the conversation's Python or R in `context`: this computer
    /// or a saved SSH host.
    pub(crate) async fn start_runtime_in(
        &self,
        project: &str,
        session: &str,
        context: &str,
        language: RuntimeLanguage,
    ) -> Result<String> {
        let _work = self.track_desktop_work().await?;
        let (manager, root) = self.conversation_runtimes(project, session).await?;
        let (worker, r_worker) = crate::runtime::workers();
        let key = match language {
            RuntimeLanguage::Python => {
                ensure!(worker.is_file(), "Python is not set up for this app");
                RuntimeKey::python(root.clone(), context)
            }
            RuntimeLanguage::R => {
                ensure!(r_worker.is_file(), "R is not set up for this app");
                RuntimeKey::r(root.clone(), context)
            }
        };
        match manager.list().into_iter().find(|info| info.key == key) {
            Some(info) if info.status != wisp_runtime::RuntimeStatus::Dead => Ok(info.runtime_id),
            // One that stopped, or could not start (say Python was not
            // there yet), is started afresh rather than reported dead.
            Some(_) => Ok(manager.restart(key, root.into()).await?.runtime_id),
            None => Ok(manager.start(key, root.into()).await?.runtime_id),
        }
    }

    /// The variables an interpreter holds, with their type and a summary.
    pub async fn runtime_objects(
        &self,
        project: &str,
        session: &str,
        id: &str,
    ) -> Result<RuntimeObjectList> {
        let _work = self.track_desktop_work().await?;
        let (manager, info, _) = self.conversation_runtime(project, session, id).await?;
        manager.inspect(&info.key).await
    }

    /// Starts an interpreter afresh: what it held in memory is lost, files
    /// it wrote stay. Returns the new interpreter's id.
    pub async fn restart_runtime(&self, project: &str, session: &str, id: &str) -> Result<String> {
        let _work = self.track_desktop_work().await?;
        let (manager, info, root) = self.conversation_runtime(project, session, id).await?;
        Ok(manager.restart(info.key, root.into()).await?.runtime_id)
    }

    /// Runs code in an interpreter, as the researcher's own; returns what
    /// it printed (an error included) and its plots.
    pub async fn run_in_runtime(
        &self,
        project: &str,
        session: &str,
        id: &str,
        code: &str,
    ) -> Result<RuntimeOutput> {
        let _work = self.track_desktop_work().await?;
        ensure!(!code.trim().is_empty(), "Write some code first");
        ensure!(
            code.len() <= wisp_runtime::MAX_CODE_BYTES,
            "The code is longer than the {} bytes an interpreter takes at once",
            wisp_runtime::MAX_CODE_BYTES
        );
        let (manager, info, root) = self.conversation_runtime(project, session, id).await?;
        self.check_runnable(session, &info.key.context_id, code)
            .await?;
        let execution = manager
            .execute(&info.key, std::path::Path::new(&root), code.to_owned())
            .await?;
        finish(execution, |response, _| {
            wisp_runtime::format_response(response)
        })
        .await
    }

    /// Runs the saved project script `path` whole in an interpreter of its
    /// language, as the WebView's Run script does
    /// (`execute_runtime_script`): what is on disk is read, so the output
    /// names the file and the digest of exactly what ran, and the
    /// interpreter keeps what it defined. The file is read where the
    /// interpreter works, which is the project's own folder for a
    /// conversation of the main line; an exploration's conversation works
    /// in a copy the Files tab does not show, so it is refused there.
    pub async fn run_script_in_runtime(
        &self,
        project: &str,
        session: &str,
        id: &str,
        path: &str,
    ) -> Result<RuntimeOutput> {
        let _work = self.track_desktop_work().await?;
        let (manager, info, root) = self.conversation_runtime(project, session, id).await?;
        ensure!(
            root == self.project_root(project).await?,
            "This conversation works in an exploration's copy of the project; run the \
             script's code from its editor instead"
        );
        let script = {
            let root = std::path::PathBuf::from(&root);
            let path = path.to_owned();
            let extension = info.key.language.script_extension();
            tokio::task::spawn_blocking(move || {
                wisp_runtime::read_project_script(&root, &path, extension)
            })
            .await?
            .map_err(anyhow::Error::msg)?
        };
        self.check_runnable(session, &info.key.context_id, &script.code)
            .await?;
        let execution = manager
            .execute_with_options(
                &info.key,
                std::path::Path::new(&root),
                script.code,
                wisp_runtime::RuntimeExecutionOptions {
                    source_name: Some(script.provenance.path.clone()),
                    ..Default::default()
                },
            )
            .await?;
        let provenance = script.provenance;
        finish(execution, move |response, runtime| {
            wisp_runtime::format_script_response(response, Some(&provenance), runtime)
        })
        .await
    }

    /// Refuses code while the project is frozen for an exploration, and
    /// code an exploration's boundary does not let reach this computer; an
    /// interpreter on an SSH host is not this computer, as in the WebView.
    async fn check_runnable(&self, session: &str, context: &str, code: &str) -> Result<()> {
        let store = &self.0.store;
        let (_, scope) =
            crate::explorations::service::working_project_in(store, &self.0.config.data, session)
                .await
                .map_err(anyhow::Error::msg)?;
        ensure!(
            !crate::explorations::service::conversation_project_write_locked(
                store,
                &scope,
                Some(session)
            )
            .await
            .map_err(anyhow::Error::msg)?,
            "The project is frozen while an exploration runs"
        );
        if !wisp_runs::exploration_isolation::is_host_local_context(context) {
            return Ok(());
        }
        if let Some(boundary) = wisp_runs::exploration_isolation::boundary_for_scope(store, &scope)
            .await
            .map_err(anyhow::Error::msg)?
        {
            boundary
                .check_local_source(code)
                .map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
}

/// Waits for one run to end; returns what it printed, worded by `format`,
/// and its plots.
async fn finish(
    mut execution: wisp_runtime::RuntimeExecution,
    format: impl FnOnce(&wisp_runtime::KernelResp, &RuntimeInfo) -> String,
) -> Result<RuntimeOutput> {
    let runtime = execution.info().clone();
    loop {
        match execution.recv().await {
            Some(RuntimeEvent::Stdout(_)) => {}
            Some(RuntimeEvent::Finished(result)) => {
                let response = result.map_err(anyhow::Error::msg)?;
                use base64::Engine as _;
                // A plot that cannot be read is left out.
                let plots = response
                    .plots
                    .iter()
                    .filter_map(|plot| {
                        base64::engine::general_purpose::STANDARD
                            .decode(plot.trim())
                            .ok()
                    })
                    .collect();
                return Ok(RuntimeOutput {
                    text: format(&response, &runtime),
                    plots,
                });
            }
            None => bail!("The interpreter ended before returning a result"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct InventoryLauncher {
        name: String,
        starts: Arc<std::sync::Mutex<Vec<std::path::PathBuf>>>,
    }
    struct InventoryKernel(String);
    #[async_trait::async_trait]
    impl wisp_runtime::RuntimeKernel for InventoryKernel {
        async fn execute(
            &mut self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: &[String],
            _: &wisp_runtime::RuntimeOutput,
        ) -> Result<wisp_runtime::KernelResp> {
            Ok(Default::default())
        }
        async fn inspect(&mut self, _: &str) -> Result<RuntimeObjectList> {
            if self.0 == "blocked-inspection" {
                std::future::pending::<()>().await;
            }
            Ok(RuntimeObjectList {
                objects: vec![RuntimeObject {
                    name: "owner".into(),
                    type_name: "str".into(),
                    summary: self.0.clone(),
                    size_bytes: None,
                }],
                total_count: 1,
            })
        }
        async fn shutdown(&mut self) -> Result<()> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl wisp_runtime::RuntimeLauncher for InventoryLauncher {
        async fn launch(
            &self,
            _: &RuntimeKey,
            cwd: &std::path::Path,
        ) -> Result<wisp_runtime::LaunchedRuntime> {
            self.starts.lock().unwrap().push(cwd.to_path_buf());
            Ok(wisp_runtime::LaunchedRuntime::new(
                Box::new(InventoryKernel(self.name.clone())),
                Default::default(),
            ))
        }
    }
    async fn inventory_worker(
        server: &Server,
        project: &str,
        frame: &str,
        starts: Arc<std::sync::Mutex<Vec<std::path::PathBuf>>>,
    ) -> RuntimeManager {
        let manager = RuntimeManager::new(Arc::new(InventoryLauncher {
            name: frame.into(),
            starts,
        }));
        *server.session(frame).runtime.lock().unwrap() = Some(manager.clone());
        // Native workers use a working folder, not the durable project ID,
        // and the manager itself belongs to a single conversation.
        let (working, scope) = crate::explorations::service::working_project_in(
            &server.0.store,
            &server.0.config.data,
            frame,
        )
        .await
        .unwrap();
        let root = if matches!(scope, wisp_store::StateScope::Exploration { .. }) {
            working.root
        } else {
            server.project_root(project).await.unwrap().into()
        };
        manager
            .start(RuntimeKey::local_python(root.to_string_lossy()), root)
            .await
            .unwrap();
        manager
    }

    #[tokio::test]
    async fn runtime_inventory_routes_cards_to_the_owner_and_rejects_stale_or_forged_handles() {
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let other_root = temp.path().join("other");
        std::fs::create_dir_all(&other_root).unwrap();
        server
            .0
            .store
            .create_project("other", "Other project", &other_root.to_string_lossy())
            .await
            .unwrap();
        let viewer = server.create_conversation(crate::PROJECT).await.unwrap();
        let sibling = server.create_conversation(crate::PROJECT).await.unwrap();
        let foreign = server.create_conversation("other").await.unwrap();
        let virgin = server.create_conversation("other").await.unwrap();
        server
            .rename_conversation("other", &foreign, "Other analysis")
            .await
            .unwrap();
        let starts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let own = inventory_worker(&server, crate::PROJECT, &viewer, starts.clone()).await;
        let hidden = inventory_worker(&server, crate::PROJECT, &sibling, starts.clone()).await;
        let target = inventory_worker(&server, "other", &foreign, starts.clone()).await;
        own.start(
            RuntimeKey::python("remote-folder", "ssh:lab"),
            "remote-folder".into(),
        )
        .await
        .unwrap();
        let rows = server
            .runtime_inventory(crate::PROJECT, &viewer, "local")
            .await
            .unwrap()
            .runtimes;
        assert_eq!(rows.len(), 2);
        let selected = rows
            .iter()
            .find(|r| r.handle.project_id == "other")
            .unwrap();
        assert_eq!(selected.project_name, "Other project");
        assert_eq!(selected.session_title, "Other analysis");
        assert_eq!(selected.handle.session_id, foreign);
        assert_eq!(selected.handle.scope_key, "mainline");
        assert_ne!(selected.runtime.key.project_id, selected.handle.project_id);
        let handle = selected.handle.clone();
        assert_eq!(
            server
                .inspect_listed_runtime(crate::PROJECT, &viewer, &handle)
                .await
                .unwrap()
                .objects[0]
                .summary,
            foreign
        );
        assert!(!server.0.sessions.lock().unwrap().contains_key(&virgin));
        // A worker on another environment is not in this environment's list.
        assert_eq!(starts.lock().unwrap().len(), 4);
        assert!(server
            .runtime_inventory("other", &viewer, "local")
            .await
            .is_err());

        let sibling_handle = server
            .runtime_inventory(crate::PROJECT, &sibling, "local")
            .await
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.handle.session_id == sibling)
            .unwrap()
            .handle;
        assert!(server
            .inspect_listed_runtime(crate::PROJECT, &viewer, &sibling_handle)
            .await
            .is_err());
        assert!(server
            .control_listed_runtime(
                crate::PROJECT,
                &viewer,
                &sibling_handle,
                RuntimeControl::Stop
            )
            .await
            .is_err());

        for field in ["project", "session", "scope", "context", "generation", "id"] {
            let mut forged = handle.clone();
            match field {
                "project" => forged.project_id = crate::PROJECT.into(),
                "session" => forged.session_id = sibling.clone(),
                "scope" => forged.scope_key = "exploration".into(),
                "context" => forged.context_id = "ssh:lab".into(),
                "generation" => forged.generation += 1,
                _ => forged.runtime_id = "missing".into(),
            }
            assert!(
                server
                    .inspect_listed_runtime(crate::PROJECT, &viewer, &forged)
                    .await
                    .is_err(),
                "{field}"
            );
            assert!(
                server
                    .control_listed_runtime(crate::PROJECT, &viewer, &forged, RuntimeControl::Stop)
                    .await
                    .is_err(),
                "{field}"
            );
        }
        assert!(server
            .control_listed_runtime(crate::PROJECT, &viewer, &handle, RuntimeControl::Dismiss)
            .await
            .is_err());
        server
            .control_listed_runtime(crate::PROJECT, &viewer, &handle, RuntimeControl::Restart)
            .await
            .unwrap();
        assert_eq!(starts.lock().unwrap().last().unwrap(), &other_root);
        let fresh = server
            .runtime_inventory(crate::PROJECT, &viewer, "local")
            .await
            .unwrap()
            .runtimes
            .into_iter()
            .find(|r| r.handle.session_id == foreign)
            .unwrap();
        assert_ne!(fresh.handle.runtime_id, handle.runtime_id);
        assert!(fresh.handle.generation > handle.generation);
        for control in [
            RuntimeControl::Stop,
            RuntimeControl::Restart,
            RuntimeControl::Dismiss,
        ] {
            assert!(server
                .control_listed_runtime(crate::PROJECT, &viewer, &handle, control)
                .await
                .is_err());
        }
        assert!(server
            .inspect_listed_runtime(crate::PROJECT, &viewer, &handle)
            .await
            .is_err());
        server
            .control_listed_runtime(crate::PROJECT, &viewer, &fresh.handle, RuntimeControl::Stop)
            .await
            .unwrap();
        assert_eq!(target.list()[0].status, wisp_runtime::RuntimeStatus::Dead);
        assert!(own
            .list()
            .iter()
            .all(|r| r.status == wisp_runtime::RuntimeStatus::Ready));
        assert_eq!(hidden.list()[0].status, wisp_runtime::RuntimeStatus::Ready);
        server
            .control_listed_runtime(
                crate::PROJECT,
                &viewer,
                &fresh.handle,
                RuntimeControl::Dismiss,
            )
            .await
            .unwrap();
        assert!(target.list().is_empty());
        assert_eq!(
            server
                .runtime_inventory(crate::PROJECT, &viewer, "local")
                .await
                .unwrap()
                .runtimes
                .len(),
            1
        );
        server.shutdown().await;
    }

    #[tokio::test]
    async fn wsl_runtime_cards_keep_context_paths_and_share_the_registered_target_start() {
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let store = &server.0.store;
        let local = store
            .get_execution_context("local")
            .await
            .unwrap()
            .unwrap()
            .config_json;
        let mut wsl = wisp_store::ExecutionContext::new("wsl:Ubuntu", "Ubuntu").unwrap();
        wsl.config_json = json!({"distro":"Ubuntu", "workdir":"/home/lab/project"}).to_string();
        store.upsert_execution_context(&wsl).await.unwrap();
        let mut ssh = wisp_store::ExecutionContext::new("ssh:Ubuntu", "Ubuntu").unwrap();
        ssh.config_json = json!({"python_executable":"/ssh/python"}).to_string();
        store.upsert_execution_context(&ssh).await.unwrap();
        assert_eq!(
            server.environments().await.unwrap().wsl.contains(&wsl.id),
            cfg!(windows)
        );
        assert_eq!(
            server.runtime_availability(&wsl.id).await.unwrap(),
            Default::default()
        );
        let saved = server
            .set_runtime_interpreters(&wsl.id, " /opt/env/bin/python ", "/opt/env/bin/Rscript")
            .await
            .unwrap();
        assert_eq!(saved.python, "/opt/env/bin/python");
        assert_eq!(saved.rscript, "/opt/env/bin/Rscript");
        assert_eq!(
            server.runtime_interpreters(&ssh.id).await.unwrap().python,
            "/ssh/python"
        );
        assert_eq!(
            store
                .get_execution_context("local")
                .await
                .unwrap()
                .unwrap()
                .config_json,
            local
        );
        wsl = store.get_execution_context(&wsl.id).await.unwrap().unwrap();
        let config: serde_json::Value = serde_json::from_str(&wsl.config_json).unwrap();
        assert_eq!(config["distro"], "Ubuntu");
        assert_eq!(config["workdir"], "/home/lab/project");
        let workers = crate::runtime::workers();
        let available = server.runtime_availability(&wsl.id).await.unwrap();
        assert_eq!(available.python, cfg!(windows) && workers.0.is_file());
        assert_eq!(available.r, cfg!(windows) && workers.1.is_file());
        wsl.capabilities_json = json!({"python_executable":"/usr/bin/python3", "rscript_executable":"/usr/bin/Rscript", "r_jsonlite":true}).to_string();
        store.upsert_execution_context(&wsl).await.unwrap();
        let detected = server
            .set_runtime_interpreters(&wsl.id, "", "")
            .await
            .unwrap();
        assert!(detected.python.is_empty() && detected.rscript.is_empty());
        assert_eq!(detected.found_python.as_deref(), Some("/usr/bin/python3"));
        assert_eq!(detected.found_rscript.as_deref(), Some("/usr/bin/Rscript"));
        assert_eq!(
            server.runtime_availability(&wsl.id).await.unwrap(),
            available
        );

        let frame = server.create_conversation(crate::PROJECT).await.unwrap();
        let starts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let manager = RuntimeManager::new(Arc::new(InventoryLauncher {
            name: frame.clone(),
            starts: starts.clone(),
        }));
        *server.session(&frame).runtime.lock().unwrap() = Some(manager.clone());
        for language in [RuntimeLanguage::Python, RuntimeLanguage::R] {
            let result = server
                .start_editor_runtime(crate::PROJECT, &frame, &wsl.id, language)
                .await;
            if cfg!(windows) {
                let id = result.unwrap();
                assert_eq!(
                    server
                        .start_editor_runtime(crate::PROJECT, &frame, &wsl.id, language)
                        .await
                        .unwrap(),
                    id
                );
                assert_eq!(
                    server
                        .runtime_objects(crate::PROJECT, &frame, &id)
                        .await
                        .unwrap()
                        .objects[0]
                        .summary,
                    frame
                );
            } else {
                assert!(result.is_err());
            }
        }
        assert_eq!(
            starts.lock().unwrap().len(),
            if cfg!(windows) { 2 } else { 0 }
        );
        let rows = server
            .runtime_inventory(crate::PROJECT, &frame, &wsl.id)
            .await
            .unwrap()
            .runtimes;
        assert_eq!(rows.len(), if cfg!(windows) { 2 } else { 0 });
        assert!(rows.iter().all(|row| row.handle.context_id == "wsl:Ubuntu"
            && row.runtime.key.context_id == "wsl:Ubuntu"));
        if let Some(row) = rows.first() {
            server
                .control_listed_runtime(
                    crate::PROJECT,
                    &frame,
                    &row.handle,
                    RuntimeControl::Restart,
                )
                .await
                .unwrap();
            assert!(server
                .inspect_listed_runtime(crate::PROJECT, &frame, &row.handle)
                .await
                .is_err());
        }
        let mut wrong_kind = wisp_store::ExecutionContext::new("wsl:Wrong", "Wrong").unwrap();
        wrong_kind.kind = wisp_store::ExecutionContextKind::Ssh;
        assert!(store.upsert_execution_context(&wrong_kind).await.is_err());
        let before = starts.lock().unwrap().len();
        for target in ["wsl:Missing", "wsl:Wrong", "Ubuntu"] {
            assert!(server
                .start_editor_runtime(crate::PROJECT, &frame, target, RuntimeLanguage::Python)
                .await
                .is_err());
        }
        assert_eq!(starts.lock().unwrap().len(), before);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn runtime_inventory_stop_interrupts_a_waiting_variable_inspection() {
        use tokio::time::{timeout, Duration};
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let frame = server.create_conversation(crate::PROJECT).await.unwrap();
        let manager = RuntimeManager::new(Arc::new(InventoryLauncher {
            name: "blocked-inspection".into(),
            starts: Arc::default(),
        }));
        *server.session(&frame).runtime.lock().unwrap() = Some(manager.clone());
        server
            .start_runtime(crate::PROJECT, &frame, RuntimeLanguage::Python)
            .await
            .unwrap();
        let handle = server
            .runtime_inventory(crate::PROJECT, &frame, "local")
            .await
            .unwrap()
            .runtimes
            .remove(0)
            .handle;
        let inspector = server.clone();
        let owner = frame.clone();
        let selected = handle.clone();
        let inspection = tokio::spawn(async move {
            inspector
                .inspect_listed_runtime(crate::PROJECT, &owner, &selected)
                .await
        });
        timeout(Duration::from_secs(5), async {
            while manager.list()[0].status != wisp_runtime::RuntimeStatus::Busy {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("inspection reached the worker");
        let stopped = timeout(
            Duration::from_secs(5),
            server.control_listed_runtime(crate::PROJECT, &frame, &handle, RuntimeControl::Stop),
        )
        .await;
        // Cleanup even when the timeout exposes the deadlock this guards.
        manager.shutdown_all().await;
        stopped
            .expect("Stop must not wait for inspection's accept lock")
            .unwrap();
        let error = inspection.await.unwrap().err().unwrap().to_string();
        assert!(error.contains("stopped"), "{error}");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn runtime_inventory_keeps_exploration_workers_private_and_refuses_frozen_restarts() {
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let root = temp.path().join("other");
        std::fs::create_dir_all(&root).unwrap();
        server
            .0
            .store
            .create_project("other", "Other", &root.to_string_lossy())
            .await
            .unwrap();
        let viewer = server.create_conversation("other").await.unwrap();
        let source = server.create_conversation(crate::PROJECT).await.unwrap();
        server
            .0
            .store
            .append_message(&source, 1, &wisp_llm::Message::user("question"))
            .await
            .unwrap();
        server
            .0
            .store
            .append_message(&source, 2, &wisp_llm::Message::assistant("answer"))
            .await
            .unwrap();
        let first = server
            .start_exploration(crate::PROJECT, &source, None, "First")
            .await
            .unwrap();
        let second = server
            .start_exploration(crate::PROJECT, &source, None, "Second")
            .await
            .unwrap();
        let starts = Arc::new(std::sync::Mutex::new(Vec::new()));
        inventory_worker(&server, "other", &viewer, starts.clone()).await;
        inventory_worker(&server, crate::PROJECT, &source, starts.clone()).await;
        inventory_worker(&server, crate::PROJECT, &first.session, starts.clone()).await;
        inventory_worker(&server, crate::PROJECT, &second.session, starts.clone()).await;
        let main = server
            .runtime_inventory("other", &viewer, "local")
            .await
            .unwrap()
            .runtimes;
        assert_eq!(main.len(), 2);
        let source_handle = main
            .iter()
            .find(|r| r.handle.session_id == source)
            .unwrap()
            .handle
            .clone();
        let frozen = server
            .control_listed_runtime("other", &viewer, &source_handle, RuntimeControl::Restart)
            .await
            .unwrap_err()
            .to_string();
        assert!(frozen.contains("frozen"), "{frozen}");
        let exploration = server
            .runtime_inventory(crate::PROJECT, &first.session, "local")
            .await
            .unwrap()
            .runtimes;
        assert_eq!(exploration.len(), 1);
        assert_eq!(exploration[0].handle.session_id, first.session);
        assert_eq!(exploration[0].handle.scope_key, first.id);
        assert_eq!(exploration[0].runtime.key.scope_key, "mainline");
        assert!(server
            .inspect_listed_runtime("other", &viewer, &exploration[0].handle)
            .await
            .is_err());
        assert!(server
            .inspect_listed_runtime(crate::PROJECT, &first.session, &source_handle)
            .await
            .is_err());
        assert!(server
            .control_listed_runtime(
                crate::PROJECT,
                &first.session,
                &source_handle,
                RuntimeControl::Stop
            )
            .await
            .is_err());
        server
            .control_listed_runtime("other", &viewer, &source_handle, RuntimeControl::Stop)
            .await
            .unwrap();
        assert_eq!(starts.lock().unwrap().len(), 4);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn an_interpreter_that_is_not_there_is_said_and_code_is_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let session = server.create_conversation(crate::PROJECT).await.unwrap();
        let gone = server
            .runtime_objects(crate::PROJECT, &session, "missing")
            .await
            .unwrap_err()
            .to_string();
        assert!(gone.contains("no longer there"), "{gone}");
        assert!(server
            .restart_runtime(crate::PROJECT, &session, "missing")
            .await
            .is_err());
        assert!(server
            .run_in_runtime(crate::PROJECT, &session, "missing", "  ")
            .await
            .unwrap_err()
            .to_string()
            .contains("Write some code"));
        let long = "x".repeat(wisp_runtime::MAX_CODE_BYTES + 1);
        assert!(server
            .run_in_runtime(crate::PROJECT, &session, "missing", &long)
            .await
            .unwrap_err()
            .to_string()
            .contains("bytes"));
        assert!(server
            .runtime_objects("other", &session, "missing")
            .await
            .is_err());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn a_saved_script_runs_whole_from_disk_and_only_from_inside_the_project() {
        /// Says what it was given to run and under which file name.
        struct Echo;
        #[async_trait::async_trait]
        impl wisp_runtime::RuntimeKernel for Echo {
            async fn execute(
                &mut self,
                _: &str,
                code: &str,
                source: Option<&str>,
                _: &[String],
                _: &wisp_runtime::RuntimeOutput,
            ) -> Result<wisp_runtime::KernelResp> {
                Ok(wisp_runtime::KernelResp {
                    stdout: format!("{source:?}|{code}"),
                    ..Default::default()
                })
            }
            async fn inspect(&mut self, _: &str) -> Result<RuntimeObjectList> {
                Ok(Default::default())
            }
            async fn shutdown(&mut self) -> Result<()> {
                Ok(())
            }
        }
        struct Launcher;
        #[async_trait::async_trait]
        impl wisp_runtime::RuntimeLauncher for Launcher {
            async fn launch(
                &self,
                _: &RuntimeKey,
                _: &std::path::Path,
            ) -> Result<wisp_runtime::LaunchedRuntime> {
                Ok(wisp_runtime::LaunchedRuntime::new(
                    Box::new(Echo),
                    wisp_runtime::RuntimeMetadata::default(),
                ))
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let session = server.create_conversation(crate::PROJECT).await.unwrap();
        *server.session(&session).runtime.lock().unwrap() =
            Some(RuntimeManager::new(Arc::new(Launcher)));
        let root = std::path::PathBuf::from(server.project_root(crate::PROJECT).await.unwrap());
        std::fs::create_dir_all(root.join("analysis")).unwrap();
        std::fs::write(root.join("analysis/qc.py"), "x = 1\nprint(x)\n").unwrap();
        std::fs::write(root.join("analysis/plot.R"), "plot(1)\n").unwrap();
        let id = server
            .start_runtime(crate::PROJECT, &session, RuntimeLanguage::Python)
            .await
            .unwrap();

        // The whole file as it is on disk, named by its path, with the
        // digest of what ran.
        let output = server
            .run_script_in_runtime(crate::PROJECT, &session, &id, "analysis/qc.py")
            .await
            .unwrap();
        assert!(
            output
                .text
                .starts_with("[runtime script] path=analysis/qc.py sha256="),
            "{}",
            output.text
        );
        assert!(
            output
                .text
                .ends_with("Some(\"analysis/qc.py\")|x = 1\nprint(x)\n"),
            "{}",
            output.text
        );

        // Only a script of the interpreter's own language, inside the
        // project, and there.
        for path in [
            "analysis/plot.R",
            "analysis/missing.py",
            "../outside.py",
            "analysis",
        ] {
            assert!(
                server
                    .run_script_in_runtime(crate::PROJECT, &session, &id, path)
                    .await
                    .is_err(),
                "{path}"
            );
        }
        #[cfg(unix)]
        {
            let elsewhere = tempfile::tempdir().unwrap();
            std::fs::write(elsewhere.path().join("secret.py"), "print('out')\n").unwrap();
            std::os::unix::fs::symlink(elsewhere.path().join("secret.py"), root.join("link.py"))
                .unwrap();
            assert!(server
                .run_script_in_runtime(crate::PROJECT, &session, &id, "link.py")
                .await
                .is_err());
        }
        assert!(server
            .run_script_in_runtime(crate::PROJECT, &session, "missing", "analysis/qc.py")
            .await
            .is_err());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn an_interpreter_that_could_not_start_starts_once_it_can() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Idle;
        #[async_trait::async_trait]
        impl wisp_runtime::RuntimeKernel for Idle {
            async fn execute(
                &mut self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: &[String],
                _: &wisp_runtime::RuntimeOutput,
            ) -> Result<wisp_runtime::KernelResp> {
                Ok(Default::default())
            }
            async fn inspect(&mut self, _: &str) -> Result<RuntimeObjectList> {
                Ok(Default::default())
            }
            async fn shutdown(&mut self) -> Result<()> {
                Ok(())
            }
        }
        /// Fails until Python is "installed".
        struct Launcher(Arc<AtomicBool>);
        #[async_trait::async_trait]
        impl wisp_runtime::RuntimeLauncher for Launcher {
            async fn launch(
                &self,
                _: &RuntimeKey,
                _: &std::path::Path,
            ) -> Result<wisp_runtime::LaunchedRuntime> {
                ensure!(
                    self.0.load(Ordering::SeqCst),
                    "Python interpreter not found"
                );
                Ok(wisp_runtime::LaunchedRuntime::new(
                    Box::new(Idle),
                    wisp_runtime::RuntimeMetadata::default(),
                ))
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let server = Server::open_with_models(
            crate::tests::config(temp.path()),
            crate::tests::models(Arc::default(), false),
        )
        .await
        .unwrap();
        let session = server.create_conversation(crate::PROJECT).await.unwrap();
        let installed = Arc::new(AtomicBool::new(false));
        let manager = RuntimeManager::new(Arc::new(Launcher(installed.clone())));
        *server.session(&session).runtime.lock().unwrap() = Some(manager);
        let missing = server
            .start_runtime(crate::PROJECT, &session, RuntimeLanguage::Python)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("Python interpreter not found"),
            "{missing}"
        );
        // Once Python is there, asking again starts it rather than saying
        // the first try died.
        installed.store(true, Ordering::SeqCst);
        let id = server
            .start_runtime(crate::PROJECT, &session, RuntimeLanguage::Python)
            .await
            .unwrap();
        // And asking while it runs gives the same one.
        assert_eq!(
            server
                .start_runtime(crate::PROJECT, &session, RuntimeLanguage::Python)
                .await
                .unwrap(),
            id
        );
        // Restarted, it is a new interpreter, and the old one is gone.
        let restarted = server
            .restart_runtime(crate::PROJECT, &session, &id)
            .await
            .unwrap();
        assert_ne!(restarted, id);
        assert!(server
            .runtime_objects(crate::PROJECT, &session, &id)
            .await
            .is_err());
        assert!(server
            .runtime_objects(crate::PROJECT, &session, &restarted)
            .await
            .is_ok());
        server.shutdown().await;
    }
}
