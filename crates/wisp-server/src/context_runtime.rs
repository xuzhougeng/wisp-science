//! Where a conversation's Python and R start: on this computer through the
//! runtime crate's own launcher, and on a saved SSH host as the WebView's
//! `TauriRuntimeLauncher` starts them there: the host must have passed its
//! check, the interpreter is the path kept on the host or the one its check
//! found, the worker is copied there once per checksum, and it is started
//! over the host's own SSH settings in its working folder. The paths, the
//! copy and the command are `wisp_runs::runtime_launch`, shared with the
//! WebView. WSL launches through the same worker deployment and command builder.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use wisp_runs::{
    runtime_launch::{self, AttachedCommand, InterpreterLanguage},
    ssh_guard, ssh_hosts, RunCommandRunner,
};
use wisp_runtime::{
    KernelClient, LaunchedRuntime, RuntimeKey, RuntimeLanguage, RuntimeLauncher, RuntimeMetadata,
    LOCAL_CONTEXT_ID, PROTOCOL_VERSION,
};

/// Starts a worker from the command built for it; tests give one that
/// starts nothing.
#[async_trait]
pub(crate) trait SpawnWorker: Send + Sync {
    async fn spawn(
        &self,
        command: &AttachedCommand,
        envs: &[(String, String)],
        language: &'static str,
        interpreter: String,
        wsl: bool,
    ) -> Result<LaunchedRuntime>;
}

/// Starts the worker as a process of this computer: `ssh` for a host.
struct ProcessSpawn;

#[async_trait]
impl SpawnWorker for ProcessSpawn {
    async fn spawn(
        &self,
        command: &AttachedCommand,
        envs: &[(String, String)],
        language: &'static str,
        interpreter: String,
        wsl: bool,
    ) -> Result<LaunchedRuntime> {
        let mut client = KernelClient::spawn_command(
            &command.program,
            &command.args,
            envs,
            command.cwd.as_deref(),
            language,
        )
        .await?;
        if wsl && language == "python" {
            client
                .configure_write_scope(&wisp_runtime::KernelWriteScope {
                    root: ".".into(),
                    skip_dirs: wisp_core::provenance::SNAPSHOT_SKIP_DIRS
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                })
                .await?;
        }
        let ready = client.ready().clone();
        Ok(LaunchedRuntime::new(
            Box::new(client),
            RuntimeMetadata {
                interpreter: Some(interpreter),
                version: Some(ready.version),
                process_id: Some(ready.pid),
            },
        ))
    }
}

/// Whether a host may be used now; the real gate is the shared one every
/// SSH use passes (OpenSSH present, a passed check, no blocked login).
type ReadyGate = fn(&wisp_store::ExecutionContext) -> Result<(), String>;

pub(crate) struct ContextRuntimeLauncher {
    local: Arc<dyn RuntimeLauncher>,
    store: wisp_store::Store,
    python_worker: PathBuf,
    r_worker: PathBuf,
    runner: Arc<dyn RunCommandRunner>,
    ready: ReadyGate,
    spawn: Arc<dyn SpawnWorker>,
    local_envs: Vec<(String, String)>,
}

impl ContextRuntimeLauncher {
    pub(crate) fn new(
        local: Arc<dyn RuntimeLauncher>,
        store: wisp_store::Store,
        python_worker: PathBuf,
        r_worker: PathBuf,
        runner: Arc<dyn RunCommandRunner>,
    ) -> Self {
        Self {
            local,
            store,
            python_worker,
            r_worker,
            runner,
            ready: ssh_hosts::require_managed_ssh_ready,
            spawn: Arc::new(ProcessSpawn),
            local_envs: Vec::new(),
        }
    }

    pub(crate) fn with_local_envs(mut self, envs: Vec<(String, String)>) -> Self {
        self.local_envs = envs;
        self
    }

    /// Saved local paths (including imported probe results) override managed
    /// discovery, just as on the legacy host. Read them at each launch so a
    /// restart uses an edit without disturbing another live interpreter.
    async fn launch_local(&self, key: &RuntimeKey, root: &Path) -> Result<LaunchedRuntime> {
        let context = self.store.get_execution_context(LOCAL_CONTEXT_ID).await?;
        let interpreter = context
            .as_ref()
            .map(|context| local_override(context, key.language))
            .transpose()?
            .flatten();
        let Some(mut interpreter) = interpreter else {
            return self.local.launch(key, root).await;
        };
        let context = context.expect("an override has a context");
        let (worker, language, shared) = match key.language {
            RuntimeLanguage::Python => (&self.python_worker, "python", InterpreterLanguage::Python),
            RuntimeLanguage::R => (&self.r_worker, "r", InterpreterLanguage::R),
        };
        if !worker.is_file() {
            bail!(
                "{language} runtime worker not found at {}",
                worker.display()
            );
        }
        interpreter = local_program(&interpreter)
            .ok_or_else(|| anyhow!("{language} interpreter not found at {interpreter}"))?
            .to_string_lossy()
            .into_owned();
        if key.language == RuntimeLanguage::R {
            interpreter = wisp_runtime::direct_rscript(Path::new(&interpreter))
                .to_string_lossy()
                .into_owned();
        }
        let mut envs = wisp_runtime::conda_prefix_envs(Path::new(&interpreter));
        // Preserve the existing credential boundary: local Python only.
        if key.language == RuntimeLanguage::Python {
            envs.extend(self.local_envs.clone());
        }
        let command = runtime_launch::build_attached_command(
            &context,
            shared,
            &interpreter,
            worker,
            None,
            root,
        )
        .map_err(anyhow::Error::msg)?;
        self.spawn
            .spawn(&command, &envs, language, interpreter, false)
            .await
    }

    #[cfg(test)]
    fn with_seams(mut self, ready: ReadyGate, spawn: Arc<dyn SpawnWorker>) -> Self {
        self.ready = ready;
        self.spawn = spawn;
        self
    }
}

#[async_trait]
impl RuntimeLauncher for ContextRuntimeLauncher {
    async fn launch(&self, key: &RuntimeKey, project_root: &Path) -> Result<LaunchedRuntime> {
        if key.context_id == LOCAL_CONTEXT_ID {
            return self.launch_local(key, project_root).await;
        }
        let context = self
            .store
            .get_execution_context(&key.context_id)
            .await?
            .ok_or_else(|| anyhow!("Execution context not found: {}", key.context_id))?;
        let wsl = context.kind == wisp_store::ExecutionContextKind::Wsl;
        if wsl {
            if !cfg!(windows) {
                bail!("WSL runtimes require Windows");
            }
        } else {
            (self.ready)(&context).map_err(anyhow::Error::msg)?;
        }
        // A host has no interpreter of this computer to fall back on.
        let (interpreter, worker, language, shared) = match key.language {
            RuntimeLanguage::Python => (
                runtime_launch::resolve_python_interpreter(&context, || None)?,
                &self.python_worker,
                "python",
                InterpreterLanguage::Python,
            ),
            RuntimeLanguage::R => (
                runtime_launch::resolve_r_interpreter(&context, || None)?,
                &self.r_worker,
                "r",
                InterpreterLanguage::R,
            ),
        };
        if !worker.is_file() {
            bail!(
                "{} runtime worker not found at {}",
                language,
                worker.display()
            );
        }
        let source = tokio::fs::read_to_string(worker).await.map_err(|error| {
            anyhow!(
                "read {language} runtime worker {}: {error}",
                worker.display()
            )
        })?;
        let remote_worker = runtime_launch::ensure_remote_worker(
            &context,
            shared,
            PROTOCOL_VERSION,
            &source,
            self.runner.as_ref(),
        )
        .await
        .map_err(|error| {
            if !wsl && ssh_guard::is_authentication_failure(&error) {
                ssh_guard::record_failure(&context.id, &error);
            }
            anyhow::Error::msg(error)
        })?;
        let command = runtime_launch::build_attached_command(
            &context,
            shared,
            &interpreter,
            worker,
            Some(&remote_worker),
            project_root,
        )
        .map_err(anyhow::Error::msg)?;
        if wsl {
            return self
                .spawn
                .spawn(&command, &[], language, interpreter, true)
                .await;
        }
        // The host's own environment is its shell's; only a password
        // sign-in is given, and taken away once the worker answered.
        let connection = ssh_hosts::SshConnection::from_execution_context(&context)
            .map_err(anyhow::Error::msg)?;
        let auth = ssh_hosts::auth_envs_for_connection(&connection).map_err(anyhow::Error::msg)?;
        let launched = self
            .spawn
            .spawn(&command, &auth, language, interpreter, false)
            .await;
        ssh_hosts::cleanup_password_auth_env(&auth);
        match &launched {
            Ok(_) => ssh_guard::record_success(&context.id),
            Err(error) => {
                let detail = error.to_string();
                if ssh_guard::is_authentication_failure(&detail) {
                    ssh_guard::record_failure(&context.id, &detail);
                }
            }
        }
        launched
    }
}

/// The shared configuration tool accepts a path or a bare command. Resolve
/// exactly that command on PATH, never another Python/R as a fallback.
pub(crate) fn local_program(interpreter: &str) -> Option<PathBuf> {
    local_program_with(interpreter, |command| which::which(command).ok())
}

fn local_program_with(
    interpreter: &str,
    lookup: impl FnOnce(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let path = Path::new(interpreter);
    if path.is_file() {
        return std::path::absolute(path).ok();
    }
    if !interpreter.is_empty() && !interpreter.contains(['/', '\\']) && !path.is_absolute() {
        return lookup(interpreter).filter(|path| path.is_file());
    }
    None
}

pub(crate) fn local_override(
    context: &wisp_store::ExecutionContext,
    language: RuntimeLanguage,
) -> Result<Option<String>> {
    let config: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&context.config_json)?;
    let found: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&context.capabilities_json)?;
    let keys = match language {
        RuntimeLanguage::Python => ["python_executable", "python_path"],
        RuntimeLanguage::R => ["rscript_executable", "rscript_path"],
    };
    let configured = keys
        .iter()
        .filter_map(|key| config.get(*key))
        .chain(found.get(keys[0]))
        .any(|value| {
            !value.is_null() && value.as_str().is_none_or(|value| !value.trim().is_empty())
        });
    if !configured {
        return Ok(None);
    }
    match language {
        RuntimeLanguage::Python => runtime_launch::resolve_python_interpreter(context, || None),
        RuntimeLanguage::R => runtime_launch::resolve_r_interpreter(context, || None),
    }
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::Mutex, time::Duration};
    use wisp_runs::{RunCommand, RunCommandOutput};

    /// Answers each command with the next exit code and keeps what it was
    /// asked; nothing is run.
    struct FakeRunner {
        exits: Mutex<VecDeque<i64>>,
        commands: Mutex<Vec<RunCommand>>,
    }

    #[async_trait]
    impl RunCommandRunner for FakeRunner {
        async fn run(
            &self,
            command: RunCommand,
            _timeout: Duration,
        ) -> Result<RunCommandOutput, String> {
            self.commands.lock().unwrap().push(command);
            let exit_code = self
                .exits
                .lock()
                .unwrap()
                .pop_front()
                .ok_or("unexpected command")?;
            Ok(RunCommandOutput {
                exit_code,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    struct Idle;

    #[async_trait]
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
        async fn inspect(&mut self, _: &str) -> Result<wisp_runtime::RuntimeObjectList> {
            Ok(Default::default())
        }
        async fn shutdown(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// Keeps the command it was given and starts nothing.
    #[derive(Default)]
    struct Recorded(
        Mutex<Vec<(AttachedCommand, &'static str, String)>>,
        Mutex<Vec<Vec<(String, String)>>>,
    );

    #[async_trait]
    impl SpawnWorker for Recorded {
        async fn spawn(
            &self,
            command: &AttachedCommand,
            envs: &[(String, String)],
            language: &'static str,
            interpreter: String,
            _: bool,
        ) -> Result<LaunchedRuntime> {
            self.1.lock().unwrap().push(envs.to_vec());
            self.0
                .lock()
                .unwrap()
                .push((command.clone(), language, interpreter.clone()));
            Ok(LaunchedRuntime::new(
                Box::new(Idle),
                RuntimeMetadata {
                    interpreter: Some(interpreter),
                    ..Default::default()
                },
            ))
        }
    }

    /// Stands for this computer's launcher.
    struct Local(Mutex<Vec<String>>);

    #[async_trait]
    impl RuntimeLauncher for Local {
        async fn launch(&self, key: &RuntimeKey, _: &Path) -> Result<LaunchedRuntime> {
            self.0.lock().unwrap().push(key.context_id.clone());
            Ok(LaunchedRuntime::new(Box::new(Idle), Default::default()))
        }
    }

    fn ready(_: &wisp_store::ExecutionContext) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn local_program_resolves_only_the_configured_path_or_command() {
        let temp = tempfile::tempdir().unwrap();
        let program = temp.path().join("custom python");
        std::fs::write(&program, "fixture").unwrap();
        let lookup = |name: &str| (name == "custom-python").then(|| program.clone());
        assert_eq!(
            local_program_with("custom-python", lookup),
            Some(program.clone())
        );
        assert_eq!(
            local_program_with(&program.to_string_lossy(), |_| panic!(
                "absolute paths do not search PATH"
            )),
            Some(program.clone())
        );
        assert!(local_program_with("missing", lookup).is_none());
        assert!(local_program_with("/missing/custom-python", |_| panic!(
            "missing paths must not fall back"
        ))
        .is_none());
        assert!(local_program_with("custom-python --option", lookup).is_none());
    }

    #[tokio::test]
    async fn local_interpreter_overrides_apply_on_restart_and_clear_to_discovery() {
        let temp = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&temp.path().join("settings.sqlite"))
            .await
            .unwrap();
        let worker = temp.path().join("worker.py");
        let r_worker = temp.path().join("worker.R");
        let python = temp.path().join("chosen python");
        let replacement = temp.path().join("another python");
        let rscript = temp.path().join("chosen Rscript");
        for path in [&worker, &r_worker, &python, &replacement, &rscript] {
            std::fs::write(path, "fixture").unwrap();
        }
        let runner = Arc::new(FakeRunner {
            exits: Mutex::default(),
            commands: Mutex::default(),
        });
        let fallback = Arc::new(Local(Mutex::default()));
        let spawned = Arc::new(Recorded::default());
        let launcher = ContextRuntimeLauncher::new(
            fallback.clone(),
            store.clone(),
            worker.clone(),
            r_worker.clone(),
            runner.clone(),
        )
        .with_local_envs(vec![("WISP_TEST_KEY".into(), "fixture-only".into())])
        .with_seams(not_checked, spawned.clone());
        let manager = wisp_runtime::RuntimeManager::new(Arc::new(launcher));
        let root = temp.path().to_path_buf();
        let key = RuntimeKey::python("project", "local");
        wisp_runs::runtime_launch::save_interpreter_config(
            &store,
            "local",
            &python.to_string_lossy(),
            &rscript.to_string_lossy(),
        )
        .await
        .unwrap();
        let first = manager.start(key.clone(), root.clone()).await.unwrap();
        assert_eq!(
            first.interpreter.as_deref(),
            Some(python.to_string_lossy().as_ref())
        );
        wisp_runs::runtime_launch::save_runtime_interpreter(
            &store,
            "local",
            InterpreterLanguage::Python,
            &replacement.to_string_lossy(),
        )
        .await
        .unwrap();
        let kept = manager.start(key.clone(), root.clone()).await.unwrap();
        assert_eq!(kept.runtime_id, first.runtime_id);
        let changed = manager.restart(key.clone(), root.clone()).await.unwrap();
        assert_eq!(
            changed.interpreter.as_deref(),
            Some(replacement.to_string_lossy().as_ref())
        );
        assert!(changed.generation > first.generation);
        let r_key = RuntimeKey::r("project", "local");
        manager.start(r_key.clone(), root.clone()).await.unwrap();
        {
            let calls = spawned.0.lock().unwrap();
            assert_eq!(calls.len(), 3);
            assert_eq!(calls[0].0.program, python);
            assert_eq!(calls[0].0.args, vec![worker.into_os_string()]);
            assert_eq!(calls[0].0.cwd.as_ref(), Some(&root));
            assert_eq!(calls[2].0.program, rscript);
            assert_eq!(
                calls[2].0.args,
                vec!["--vanilla".into(), r_worker.into_os_string()]
            );
        }
        let supplied = spawned.1.lock().unwrap().clone();
        assert!(supplied[..2]
            .iter()
            .all(|envs| envs.contains(&("WISP_TEST_KEY".into(), "fixture-only".into()))));
        assert!(!supplied[2].iter().any(|(name, _)| name == "WISP_TEST_KEY"));
        // A missing explicit path must fail, without silently choosing a
        // different interpreter; clearing it intentionally restores discovery.
        wisp_runs::runtime_launch::save_runtime_interpreter(
            &store,
            "local",
            InterpreterLanguage::Python,
            &root.join("gone").to_string_lossy(),
        )
        .await
        .unwrap();
        assert!(manager.restart(key.clone(), root.clone()).await.is_err());
        assert!(fallback.0.lock().unwrap().is_empty());
        wisp_runs::runtime_launch::save_runtime_interpreter(
            &store,
            "local",
            InterpreterLanguage::Python,
            "",
        )
        .await
        .unwrap();
        manager.restart(key.clone(), root).await.unwrap();
        assert_eq!(*fallback.0.lock().unwrap(), vec!["local"]);
        assert!(runner.commands.lock().unwrap().is_empty());
        manager.stop(&key).await;
        manager.stop(&r_key).await;
    }

    fn not_checked(context: &wisp_store::ExecutionContext) -> Result<(), String> {
        Err(format!("no successful probe yet for {}", context.id))
    }

    #[tokio::test]
    async fn wsl_interpreter_path_edits_apply_on_restart_and_clearing_restores_detection() {
        let temp = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&temp.path().join("store.sqlite"))
            .await
            .unwrap();
        let mut context =
            wisp_store::ExecutionContext::new("wsl:Ubuntu-Lab", "Ubuntu Lab").unwrap();
        context.config_json = serde_json::json!({"distro":"Ubuntu Lab"}).to_string();
        context.capabilities_json = serde_json::json!({"python_executable":"/usr/bin/python3", "rscript_executable":"/usr/bin/Rscript", "r_jsonlite":true}).to_string();
        store.upsert_execution_context(&context).await.unwrap();
        let worker = temp.path().join("worker.py");
        let r_worker = temp.path().join("worker.R");
        std::fs::write(&worker, "fake worker, never run").unwrap();
        std::fs::write(&r_worker, "fake worker, never run").unwrap();
        let runner = Arc::new(FakeRunner {
            exits: Mutex::new([0; 6].into()),
            commands: Mutex::default(),
        });
        let spawned = Arc::new(Recorded::default());
        let launcher = ContextRuntimeLauncher::new(
            Arc::new(Local(Mutex::default())),
            store.clone(),
            worker,
            r_worker,
            runner.clone(),
        )
        .with_seams(not_checked, spawned.clone());
        let manager = wisp_runtime::RuntimeManager::new(Arc::new(launcher));
        let root = temp.path().join("project with spaces");
        let keys = [
            RuntimeKey::python("project", &context.id),
            RuntimeKey::r("project", &context.id),
        ];
        if !cfg!(windows) {
            assert!(manager
                .start(keys[0].clone(), root)
                .await
                .unwrap_err()
                .to_string()
                .contains("require Windows"));
            assert!(spawned.0.lock().unwrap().is_empty());
            assert!(runner.commands.lock().unwrap().is_empty());
            manager.shutdown_all().await;
            return;
        }
        for key in &keys {
            manager.start(key.clone(), root.clone()).await.unwrap();
        }
        wisp_runs::runtime_launch::save_interpreter_config(
            &store,
            &context.id,
            "/opt/lab env/bin/python",
            "/opt/lab env/bin/Rscript",
        )
        .await
        .unwrap();
        assert!(manager.list().iter().all(|row| row
            .interpreter
            .as_deref()
            .unwrap()
            .starts_with("/usr/bin/")));
        for key in &keys {
            manager.restart(key.clone(), root.clone()).await.unwrap();
        }
        assert!(manager.list().iter().all(|row| row
            .interpreter
            .as_deref()
            .unwrap()
            .starts_with("/opt/lab env/bin/")));
        wisp_runs::runtime_launch::save_interpreter_config(&store, &context.id, "", "")
            .await
            .unwrap();
        for key in &keys {
            manager.restart(key.clone(), root.clone()).await.unwrap();
        }
        assert!(manager.list().iter().all(|row| row
            .interpreter
            .as_deref()
            .unwrap()
            .starts_with("/usr/bin/")));
        {
            let recorded = spawned.0.lock().unwrap();
            assert_eq!(recorded.len(), 6);
            assert_eq!(
                recorded
                    .iter()
                    .map(|(_, _, path)| path.as_str())
                    .collect::<Vec<_>>(),
                [
                    "/usr/bin/python3",
                    "/usr/bin/Rscript",
                    "/opt/lab env/bin/python",
                    "/opt/lab env/bin/Rscript",
                    "/usr/bin/python3",
                    "/usr/bin/Rscript"
                ]
            );
            for (command, _, path) in recorded.iter() {
                assert_eq!(command.program, Path::new("wsl.exe"));
                assert!(command.args.iter().any(|arg| arg == "Ubuntu Lab"));
                assert!(command.args.iter().any(|arg| arg == root.as_os_str()));
                assert!(
                    command
                        .args
                        .last()
                        .unwrap()
                        .to_string_lossy()
                        .contains(path),
                    "{:?}",
                    command.args
                );
            }
        }
        assert_eq!(runner.commands.lock().unwrap().len(), 6);
        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn a_host_interpreter_starts_over_ssh_and_this_computer_keeps_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&temp.path().join("wisp.sqlite"))
            .await
            .unwrap();
        let worker = temp.path().join("kernel_worker.py");
        std::fs::write(&worker, "print('worker')\n").unwrap();
        let r_worker = temp.path().join("kernel_worker.R");
        std::fs::write(&r_worker, "cat('worker')\n").unwrap();
        let mut host = wisp_store::ExecutionContext::new("ssh:launch-test-gpu", "gpu").unwrap();
        host.kind = wisp_store::ExecutionContextKind::Ssh;
        host.config_json = serde_json::json!({
            "user": "alice",
            "host_name": "gpu.example",
            "workdir": "/scratch/my project",
            "python_executable": "/opt/conda/bin/python"
        })
        .to_string();
        host.capabilities_json = serde_json::json!({
            "rscript_executable": "/usr/bin/Rscript",
            "r_jsonlite": true
        })
        .to_string();
        store.upsert_execution_context(&host).await.unwrap();
        let mut wsl = wisp_store::ExecutionContext::new("wsl:Ubuntu", "Ubuntu").unwrap();
        wsl.kind = wisp_store::ExecutionContextKind::Wsl;
        store.upsert_execution_context(&wsl).await.unwrap();

        // The worker is not there yet: checked, then copied.
        let runner = Arc::new(FakeRunner {
            exits: Mutex::new([1, 0, 0].into()),
            commands: Mutex::default(),
        });
        let local = Arc::new(Local(Mutex::default()));
        let spawned = Arc::new(Recorded::default());
        let launcher = ContextRuntimeLauncher::new(
            local.clone(),
            store.clone(),
            worker,
            r_worker,
            runner.clone(),
        )
        .with_seams(ready, spawned.clone());
        let root = temp.path().join("project");

        let python = RuntimeKey::python("project", "ssh:launch-test-gpu");
        let launched = launcher.launch(&python, &root).await.unwrap();
        drop(launched);
        {
            let commands = runner.commands.lock().unwrap();
            assert_eq!(commands.len(), 2);
            assert_eq!(commands[0].program, "ssh");
            assert_eq!(commands[0].script, "check python runtime worker");
            assert_eq!(commands[1].script, "deploy python runtime worker");
            assert_eq!(commands[1].stdin.as_deref(), Some("print('worker')\n"));
            assert!(commands[1].args.contains(&"alice@gpu.example".to_owned()));
        }
        {
            let spawned = spawned.0.lock().unwrap();
            let (command, language, interpreter) = &spawned[0];
            assert_eq!(*language, "python");
            // The path kept on the host wins over what a check found.
            assert_eq!(interpreter, "/opt/conda/bin/python");
            assert_eq!(command.program, PathBuf::from("ssh"));
            let script = command.args.last().unwrap().to_string_lossy().into_owned();
            assert!(
                script.starts_with("cd '/scratch/my project' && exec '/opt/conda/bin/python' "),
                "{script}"
            );
            assert!(script.contains("\"$HOME\"/'.wisp-science/runtime/python-v"));
        }

        // R uses what the check found; its worker is already there.
        let r = RuntimeKey::r("project", "ssh:launch-test-gpu");
        drop(launcher.launch(&r, &root).await.unwrap());
        assert_eq!(runner.commands.lock().unwrap().len(), 3);
        {
            let spawned = spawned.0.lock().unwrap();
            let (command, language, interpreter) = &spawned[1];
            assert_eq!((*language, interpreter.as_str()), ("r", "/usr/bin/Rscript"));
            let script = command.args.last().unwrap().to_string_lossy().into_owned();
            assert!(script.contains("--vanilla"), "{script}");
        }

        // This computer goes to its own launcher; WSL and unknown places
        // are refused before anything runs.
        drop(
            launcher
                .launch(&RuntimeKey::python("project", LOCAL_CONTEXT_ID), &root)
                .await
                .unwrap(),
        );
        assert_eq!(*local.0.lock().unwrap(), vec!["local".to_owned()]);
        for (id, said) in [
            (
                "wsl:Ubuntu",
                if cfg!(windows) {
                    "interpreter is unknown"
                } else {
                    "require Windows"
                },
            ),
            ("ssh:launch-test-missing", "not found"),
        ] {
            let error = match launcher
                .launch(&RuntimeKey::python("project", id), &root)
                .await
            {
                Ok(_) => panic!("{id} started"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains(said), "{error}");
        }
        assert_eq!(runner.commands.lock().unwrap().len(), 3);
        assert_eq!(spawned.0.lock().unwrap().len(), 2);
        if cfg!(windows) {
            wsl.capabilities_json = serde_json::json!({"python_executable":"/usr/bin/python3","rscript_executable":"/usr/bin/Rscript","r_jsonlite":true}).to_string();
            store.upsert_execution_context(&wsl).await.unwrap();
            runner.exits.lock().unwrap().extend([0, 0]);
            for key in [
                RuntimeKey::python("project", &wsl.id),
                RuntimeKey::r("project", &wsl.id),
            ] {
                drop(launcher.launch(&key, &root).await.unwrap());
            }
            let calls = spawned.0.lock().unwrap();
            for (command, _, _) in &calls[2..] {
                assert_eq!(command.program, Path::new("wsl.exe"));
                assert!(command.args.iter().any(|arg| arg == "Ubuntu"));
            }
        }
    }

    #[tokio::test]
    async fn a_host_that_has_not_passed_a_check_or_has_no_python_starts_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&temp.path().join("wisp.sqlite"))
            .await
            .unwrap();
        let worker = temp.path().join("kernel_worker.py");
        std::fs::write(&worker, "print('worker')\n").unwrap();
        let mut host = wisp_store::ExecutionContext::new("ssh:launch-test-bare", "bare").unwrap();
        host.kind = wisp_store::ExecutionContextKind::Ssh;
        store.upsert_execution_context(&host).await.unwrap();
        let runner = Arc::new(FakeRunner {
            exits: Mutex::default(),
            commands: Mutex::default(),
        });
        let spawned = Arc::new(Recorded::default());
        let key = RuntimeKey::python("project", "ssh:launch-test-bare");
        let unchecked = ContextRuntimeLauncher::new(
            Arc::new(Local(Mutex::default())),
            store.clone(),
            worker.clone(),
            temp.path().join("missing.R"),
            runner.clone(),
        )
        .with_seams(not_checked, spawned.clone());
        let error = match unchecked.launch(&key, temp.path()).await {
            Ok(_) => panic!("started without a check"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("no successful probe"), "{error}");

        let checked = ContextRuntimeLauncher::new(
            Arc::new(Local(Mutex::default())),
            store,
            worker,
            temp.path().join("missing.R"),
            runner.clone(),
        )
        .with_seams(ready, spawned.clone());
        let error = match checked.launch(&key, temp.path()).await {
            Ok(_) => panic!("started without a Python"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("Python interpreter is unknown"), "{error}");
        assert!(runner.commands.lock().unwrap().is_empty());
        assert!(spawned.0.lock().unwrap().is_empty());
    }
}
