use super::{EnvironmentSnapshot, ExecLog, Store};
use anyhow::Result;
use sha2::{Digest, Sha256};
use sqlx::Row;

pub fn canonical_json(value: &serde_json::Value) -> String {
    fn sorted(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(object) => {
                let mut keys = object.keys().collect::<Vec<_>>();
                keys.sort_unstable();
                let mut out = serde_json::Map::new();
                for key in keys {
                    out.insert(key.clone(), sorted(&object[key]));
                }
                serde_json::Value::Object(out)
            }
            serde_json::Value::Array(values) => {
                serde_json::Value::Array(values.iter().map(sorted).collect())
            }
            other => other.clone(),
        }
    }

    serde_json::to_string(&sorted(value)).expect("serializing serde_json::Value cannot fail")
}

pub fn canonical_json_sha256(value: &serde_json::Value) -> (String, String) {
    let canonical = canonical_json(value);
    let mut digest = Sha256::new();
    digest.update(canonical.as_bytes());
    (canonical, hex::encode(digest.finalize()))
}

fn exec_log_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ExecLog> {
    let written: String = row.try_get("files_written")?;
    let read: String = row.try_get("files_read")?;
    Ok(ExecLog {
        id: row.try_get("id")?,
        frame_id: row.try_get("frame_id")?,
        cell_index: row.try_get("cell_index")?,
        tool: row.try_get("tool")?,
        language: row.try_get("language")?,
        source: row.try_get("source")?,
        stdout: row.try_get("stdout").unwrap_or_default(),
        stderr: row.try_get("stderr").unwrap_or_default(),
        exit_status: row.try_get("exit_status")?,
        wall_s: row.try_get("wall_s").ok(),
        files_written: serde_json::from_str(&written).unwrap_or_default(),
        files_read: serde_json::from_str(&read).unwrap_or_default(),
        // Asked for as text, SQLite's NULL would come back as an empty hash.
        env_hash: row.try_get::<Option<String>, _>("env_hash").ok().flatten(),
    })
}

async fn insert_env_snapshot(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    env_name: Option<&str>,
    snapshot: &serde_json::Value,
) -> Result<String> {
    let (snapshot_json, hash) = canonical_json_sha256(snapshot);
    let packages_json = snapshot
        .get("packages")
        .map(canonical_json)
        .unwrap_or_else(|| "[]".into());
    let now = chrono::Utc::now().timestamp();
    sqlx::query(
        "INSERT INTO env_snapshots(\
           hash,env_name,packages_json,snapshot_json,hash_algorithm,created_at\
         ) VALUES(?,?,?,?,?,?) \
         ON CONFLICT(hash) DO UPDATE SET \
           env_name=COALESCE(env_snapshots.env_name,excluded.env_name),\
           snapshot_json=excluded.snapshot_json,hash_algorithm='sha256'",
    )
    .bind(&hash)
    .bind(env_name)
    .bind(packages_json)
    .bind(snapshot_json)
    .bind("sha256")
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(hash)
}

fn environment_snapshot(row: sqlx::sqlite::SqliteRow) -> Result<EnvironmentSnapshot> {
    Ok(EnvironmentSnapshot {
        hash: row.try_get("hash")?,
        env_name: row.try_get("env_name")?,
        packages_json: row.try_get("packages_json")?,
        snapshot_json: row.try_get("snapshot_json")?,
        hash_algorithm: row.try_get("hash_algorithm")?,
        created_at: row.try_get("created_at")?,
    })
}

/// The content of one file an execution wrote, as it left it, or read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionFile {
    pub path: String,
    pub sha256: String,
    pub size_bytes: i64,
}

/// The execution in a conversation that made a file.
#[derive(Debug, Clone)]
pub struct ProducingExecution {
    pub log: ExecLog,
    /// The conversation it ran in, as it is titled now.
    pub conversation: Option<String>,
    pub created_at: i64,
    /// The execution is known to have written exactly this content. Without
    /// it, it is the last recorded execution that wrote the path before the
    /// content was registered.
    pub content_matched: bool,
}

/// An execution that wrote a path.
struct Writer {
    id: String,
    /// Its conversation and its place among the executions there.
    frame_id: String,
    cell_index: i64,
    created_at: i64,
    /// The content it left there, when that was kept.
    left: Option<String>,
}

/// The last execution that wrote a file before some moment.
#[derive(Debug, Clone)]
pub struct LastWriter {
    pub log: ExecLog,
    /// The conversation it ran in, as it is titled now.
    pub conversation: Option<String>,
    pub created_at: i64,
    /// The SHA-256 of what it left in the file, when that was kept.
    pub left: Option<String>,
}

/// One file the project's conversations wrote, at the last execution that
/// wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenFile {
    pub path: String,
    pub frame_id: String,
    pub conversation: Option<String>,
    pub written_at: i64,
}

/// The project-relative path a logical key names. The same file is
/// registered as `path:…` by a run or the paper tools and as `source:…` when
/// a reply links it; both name one file.
pub fn workspace_path_of(logical_key: &str) -> Option<&str> {
    let path = logical_key
        .strip_prefix("path:")
        .or_else(|| logical_key.strip_prefix("source:"))?;
    // A linked file outside the project keeps its absolute path.
    let absolute = path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':');
    (!path.is_empty() && !absolute).then_some(path)
}

/// Whether two project-relative paths name one file. Windows keeps linked
/// paths in lower case.
pub fn same_workspace_path(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

impl Store {
    /// Keeps what `execution_id` left in its result files.
    pub async fn record_execution_outputs(
        &self,
        execution_id: &str,
        outputs: &[ExecutionFile],
    ) -> Result<()> {
        self.record_execution_files("execution_outputs", execution_id, outputs)
            .await
    }

    /// Keeps what `execution_id` read to make its result files.
    pub async fn record_execution_inputs(
        &self,
        execution_id: &str,
        inputs: &[ExecutionFile],
    ) -> Result<()> {
        self.record_execution_files("execution_inputs", execution_id, inputs)
            .await
    }

    /// Keeps what `execution_id` took from the memory of its session, as the
    /// session said: a JSON object with the session's own name of the call
    /// under `call`.
    pub async fn record_execution_session(
        &self,
        execution_id: &str,
        session: &serde_json::Value,
    ) -> Result<()> {
        if let Some(store) = self
            .route_entity("execution_log", "id", execution_id)
            .await?
        {
            return Box::pin(store.record_execution_session(execution_id, session)).await;
        }
        let call = session["call"].as_str().unwrap_or_default().trim();
        if call.is_empty() {
            anyhow::bail!("What an execution took from its session needs the session's call");
        }
        sqlx::query(
            "INSERT INTO execution_sessions(execution_id,call,session_json) VALUES(?,?,?) \
             ON CONFLICT(execution_id) DO UPDATE SET \
               call=excluded.call,session_json=excluded.session_json",
        )
        .bind(execution_id)
        .bind(call)
        .bind(canonical_json(session))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What `execution_id` took from the memory of its session, if that was
    /// kept.
    pub async fn session_of_execution(
        &self,
        execution_id: &str,
    ) -> Result<Option<serde_json::Value>> {
        if let Some(store) = self
            .route_entity("execution_log", "id", execution_id)
            .await?
        {
            return Box::pin(store.session_of_execution(execution_id)).await;
        }
        let kept: Option<String> =
            sqlx::query_scalar("SELECT session_json FROM execution_sessions WHERE execution_id=?")
                .bind(execution_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()))
    }

    /// The execution of `project_id` that a session called `call`, with the
    /// conversation it ran in and when.
    pub async fn execution_of_session_call(
        &self,
        project_id: &str,
        call: &str,
    ) -> Result<Option<LastWriter>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.execution_of_session_call(project_id, call)).await;
        }
        let row = sqlx::query(
            "SELECT e.* FROM execution_sessions s \
             JOIN execution_log e ON e.id=s.execution_id \
             JOIN frames f ON f.id=e.frame_id \
             WHERE s.call=? AND f.project_id=? LIMIT 1",
        )
        .bind(call)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let log = exec_log_from_row(&row)?;
        Ok(Some(LastWriter {
            conversation: self.session_title(&log.frame_id).await?,
            created_at: row.try_get("created_at")?,
            log,
            left: None,
        }))
    }

    async fn record_execution_files(
        &self,
        table: &'static str,
        execution_id: &str,
        files: &[ExecutionFile],
    ) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        if let Some(store) = self
            .route_entity("execution_log", "id", execution_id)
            .await?
        {
            return Box::pin(store.record_execution_files(table, execution_id, files)).await;
        }
        let insert = format!(
            "INSERT INTO {table}(execution_id,path,sha256,size_bytes) VALUES(?,?,?,?) \
             ON CONFLICT(execution_id,path) DO UPDATE SET \
               sha256=excluded.sha256,size_bytes=excluded.size_bytes"
        );
        let mut tx = self.begin_write().await?;
        for file in files {
            sqlx::query(&insert)
                .bind(execution_id)
                .bind(&file.path)
                .bind(&file.sha256)
                .bind(file.size_bytes)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// What the execution that left exactly the content `checksum` at `path`
    /// had read, the last one when several did. Empty when no execution is
    /// known to have left it, or its inputs were not kept. A file that it
    /// wrote again is left out: that this has other content now is its doing.
    pub async fn inputs_of_execution_result(
        &self,
        project_id: &str,
        path: &str,
        checksum: &str,
    ) -> Result<Vec<ExecutionFile>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.inputs_of_execution_result(project_id, path, checksum)).await;
        }
        // The same choice as `producing_execution` makes by content.
        let made: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT e.id,o.path,e.files_written FROM execution_outputs o \
             JOIN execution_log e ON e.id=o.execution_id JOIN frames f ON f.id=e.frame_id \
             WHERE o.sha256=? AND f.project_id=? AND f.exploration_id IS NULL \
             ORDER BY e.created_at DESC,e.cell_index DESC,e.id",
        )
        .bind(checksum)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let Some((execution, _, written)) = made
            .iter()
            .find(|(_, output, _)| same_workspace_path(output, path))
        else {
            return Ok(Vec::new());
        };
        let written: Vec<String> = serde_json::from_str(written).unwrap_or_default();
        let mut inputs = self.inputs_of_execution(execution).await?;
        inputs.retain(|input| {
            !written
                .iter()
                .any(|written| same_workspace_path(written, &input.path))
        });
        Ok(inputs)
    }

    /// The content of the project files `execution_id` read, where that was
    /// kept.
    pub async fn inputs_of_execution(&self, execution_id: &str) -> Result<Vec<ExecutionFile>> {
        if let Some(store) = self
            .route_entity("execution_log", "id", execution_id)
            .await?
        {
            return Box::pin(store.inputs_of_execution(execution_id)).await;
        }
        let rows: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT path,sha256,size_bytes FROM execution_inputs WHERE execution_id=? ORDER BY path",
        )
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(path, sha256, size_bytes)| ExecutionFile {
                path,
                sha256,
                size_bytes,
            })
            .collect())
    }

    /// The execution in one of the project's own conversations that made the
    /// file at `path` with the content `checksum`, registered at
    /// `registered_at`. An execution known to have left other content there
    /// is never named.
    pub async fn producing_execution(
        &self,
        project_id: &str,
        path: &str,
        checksum: Option<&str>,
        registered_at: i64,
    ) -> Result<Option<ProducingExecution>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.producing_execution(project_id, path, checksum, registered_at))
                .await;
        }
        let candidates = self.writers_of(project_id, path).await?;
        let exact = checksum.and_then(|checksum| {
            candidates
                .iter()
                .find(|found| found.left.as_deref() == Some(checksum))
        });
        let (found, content_matched) = match exact {
            Some(found) => (found, true),
            None => {
                // Never let a later edit claim an earlier version. A known
                // conflicting write also invalidates older unmeasured guesses.
                let Some(found) = candidates
                    .iter()
                    .find(|w| w.created_at <= registered_at)
                    .filter(|w| w.left.is_none() || checksum.is_none())
                else {
                    return Ok(None);
                };
                (found, false)
            }
        };
        let row = sqlx::query("SELECT * FROM execution_log WHERE id=?")
            .bind(&found.id)
            .fetch_one(&self.pool)
            .await?;
        let log = exec_log_from_row(&row)?;
        Ok(Some(ProducingExecution {
            conversation: self.session_title(&log.frame_id).await?,
            created_at: found.created_at,
            content_matched,
            log,
        }))
    }

    /// Every execution in the project's own conversations that wrote `path`,
    /// newest first.
    async fn writers_of(&self, project_id: &str, path: &str) -> Result<Vec<Writer>> {
        // See `find_provenance_by_path` for the substring prefilter.
        let needle = serde_json::to_string(path).unwrap_or_default();
        let escaped = needle
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let rows = sqlx::query(
            "SELECT e.id,e.frame_id,e.cell_index,e.files_written,e.created_at,\
                    o.path AS output_path,o.sha256 \
             FROM execution_log e JOIN frames f ON f.id=e.frame_id \
             LEFT JOIN execution_outputs o ON o.execution_id=e.id \
             WHERE f.project_id=? AND f.exploration_id IS NULL \
               AND e.files_written LIKE '%' || ? || '%' ESCAPE '\\' \
             ORDER BY e.created_at DESC,e.cell_index DESC,e.id",
        )
        .bind(project_id)
        .bind(&escaped)
        .fetch_all(&self.pool)
        .await?;
        let mut writers: Vec<Writer> = Vec::new();
        for row in &rows {
            let id: String = row.try_get("id")?;
            let left = match row.try_get::<Option<String>, _>("output_path")? {
                Some(output) if same_workspace_path(&output, path) => {
                    row.try_get::<Option<String>, _>("sha256")?
                }
                _ => None,
            };
            // One row per kept output of an execution, together.
            if let Some(known) = writers.last_mut().filter(|known| known.id == id) {
                known.left = known.left.take().or(left);
                continue;
            }
            let written: String = row.try_get("files_written")?;
            let written: Vec<String> = serde_json::from_str(&written).unwrap_or_default();
            if written.iter().any(|file| same_workspace_path(file, path)) {
                writers.push(Writer {
                    id,
                    frame_id: row.try_get("frame_id")?,
                    cell_index: row.try_get("cell_index")?,
                    created_at: row.try_get("created_at")?,
                    left,
                });
            }
        }
        Ok(writers)
    }

    /// The last execution in one of the project's own conversations that
    /// wrote `path` no later than `before`, whatever it left there. `later`
    /// names executions known to have run after the one meant, such as the one
    /// asking. Times are whole seconds, so within a conversation the order of
    /// its executions decides what ran after those as well.
    pub async fn last_writer(
        &self,
        project_id: &str,
        path: &str,
        before: i64,
        later: &[String],
    ) -> Result<Option<LastWriter>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.last_writer(project_id, path, before, later)).await;
        }
        let writers = self.writers_of(project_id, path).await?;
        let mut limits: Vec<(String, i64)> = Vec::new();
        for id in later {
            limits.extend(
                sqlx::query_as("SELECT frame_id,cell_index FROM execution_log WHERE id=?")
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await?,
            );
        }
        let Some(found) = writers.into_iter().find(|writer| {
            writer.created_at <= before
                && !later.contains(&writer.id)
                && !limits
                    .iter()
                    .any(|(frame, cell)| *frame == writer.frame_id && writer.cell_index > *cell)
        }) else {
            return Ok(None);
        };
        let row = sqlx::query("SELECT * FROM execution_log WHERE id=?")
            .bind(&found.id)
            .fetch_one(&self.pool)
            .await?;
        let log = exec_log_from_row(&row)?;
        Ok(Some(LastWriter {
            conversation: self.session_title(&log.frame_id).await?,
            created_at: found.created_at,
            left: found.left,
            log,
        }))
    }

    /// The project's own conversation that was active last.
    pub async fn latest_project_conversation(&self, project_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.latest_project_conversation(project_id)).await;
        }
        Ok(sqlx::query_scalar(
            "SELECT id FROM frames WHERE project_id=? AND exploration_id IS NULL \
             ORDER BY parent_frame_id IS NOT NULL,updated_at DESC,id LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Every file the project's own conversations wrote, newest first.
    pub async fn files_written_in_project(&self, project_id: &str) -> Result<Vec<WrittenFile>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.files_written_in_project(project_id)).await;
        }
        let rows = sqlx::query(
            "SELECT e.frame_id,e.files_written,e.created_at \
             FROM execution_log e JOIN frames f ON f.id=e.frame_id \
             WHERE f.project_id=? AND f.exploration_id IS NULL AND e.files_written<>'[]' \
             ORDER BY e.created_at DESC,e.cell_index DESC,e.id",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut seen = std::collections::HashSet::new();
        // Asked once per conversation: an unnamed one is called by its first
        // message.
        let mut titles: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        let mut files = Vec::new();
        for row in rows {
            let frame_id: String = row.try_get("frame_id")?;
            if !titles.contains_key(&frame_id) {
                let title = self.session_title(&frame_id).await?;
                titles.insert(frame_id.clone(), title);
            }
            let written: String = row.try_get("files_written")?;
            let written: Vec<String> = serde_json::from_str(&written).unwrap_or_default();
            for path in written {
                if seen.insert(path.clone()) {
                    files.push(WrittenFile {
                        path,
                        frame_id: frame_id.clone(),
                        conversation: titles.get(&frame_id).cloned().flatten(),
                        written_at: row.try_get("created_at")?,
                    });
                }
            }
        }
        Ok(files)
    }

    /// Next `cell_index` for a frame = count of existing rows.
    pub async fn next_cell_index(&self, frame_id: &str) -> Result<i64> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.next_cell_index(frame_id)).await;
        }
        let n: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM execution_log WHERE frame_id=?")
            .bind(frame_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(n.0)
    }

    pub async fn insert_execution_log(&self, e: &ExecLog) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", &e.frame_id).await? {
            return Box::pin(store.insert_execution_log(e)).await;
        }
        self.retain_environment_snapshot(e.env_hash.as_deref())
            .await?;
        let now = chrono::Utc::now().timestamp();
        let fw = serde_json::to_string(&e.files_written).unwrap_or_else(|_| "[]".into());
        let fr = serde_json::to_string(&e.files_read).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO execution_log(id,frame_id,cell_index,tool,language,source,stdout,stderr,\
             exit_status,wall_s,files_written,files_read,env_hash,created_at) \
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(&e.id)
        .bind(&e.frame_id)
        .bind(e.cell_index)
        .bind(&e.tool)
        .bind(&e.language)
        .bind(&e.source)
        .bind(&e.stdout)
        .bind(&e.stderr)
        .bind(&e.exit_status)
        .bind(e.wall_s)
        .bind(&fw)
        .bind(&fr)
        .bind(&e.env_hash)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Keep the environment some code ran in, named by its content. `snapshot`
    /// lists the packages under `packages`.
    pub async fn record_env_snapshot(
        &self,
        env_name: Option<&str>,
        snapshot: &serde_json::Value,
    ) -> Result<String> {
        let mut tx = self.begin_write().await?;
        let hash = insert_env_snapshot(&mut tx, env_name, snapshot).await?;
        tx.commit().await?;
        Ok(hash)
    }

    pub async fn get_env_snapshot(&self, hash: &str) -> Result<Option<(Option<String>, String)>> {
        if let Some(store) = self.route_entity("env_snapshots", "hash", hash).await? {
            return Box::pin(store.get_env_snapshot(hash)).await;
        }
        let row: Option<(Option<String>, String)> =
            sqlx::query_as("SELECT env_name, packages_json FROM env_snapshots WHERE hash=?")
                .bind(hash)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row)
    }

    /// The environment kept under `hash`, as the interpreter described it:
    /// its language, version and platform beside the packages.
    pub async fn get_environment_snapshot(
        &self,
        hash: &str,
    ) -> Result<Option<EnvironmentSnapshot>> {
        if let Some(store) = self.route_entity("env_snapshots", "hash", hash).await? {
            return Box::pin(store.get_environment_snapshot(hash)).await;
        }
        let row = sqlx::query(
            "SELECT hash,env_name,packages_json,snapshot_json,hash_algorithm,created_at \
             FROM env_snapshots WHERE hash=?",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?;
        row.map(environment_snapshot).transpose()
    }

    pub async fn record_run_environment_snapshot(
        &self,
        run_id: &str,
        env_name: Option<&str>,
        snapshot: &serde_json::Value,
    ) -> Result<String> {
        if let Some(store) = self.route_entity("runs", "id", run_id).await? {
            return Box::pin(store.record_run_environment_snapshot(run_id, env_name, snapshot))
                .await;
        }
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM runs WHERE id=?)")
            .bind(run_id)
            .fetch_one(&self.pool)
            .await?;
        if !exists {
            anyhow::bail!("Run does not exist");
        }
        let mut tx = self.begin_write().await?;
        let hash = insert_env_snapshot(&mut tx, env_name, snapshot).await?;
        sqlx::query(
            "INSERT INTO run_environment_snapshots(run_id,env_snapshot_hash) VALUES(?,?) \
             ON CONFLICT(run_id) DO UPDATE SET env_snapshot_hash=excluded.env_snapshot_hash",
        )
        .bind(run_id)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(hash)
    }

    pub async fn get_run_environment_snapshot(
        &self,
        run_id: &str,
    ) -> Result<Option<EnvironmentSnapshot>> {
        if let Some(store) = self.route_entity("runs", "id", run_id).await? {
            return Box::pin(store.get_run_environment_snapshot(run_id)).await;
        }
        let row = sqlx::query(
            "SELECT environment.hash,environment.env_name,environment.packages_json,\
                    environment.snapshot_json,environment.hash_algorithm,environment.created_at \
             FROM run_environment_snapshots run_environment \
             JOIN env_snapshots environment \
               ON environment.hash=run_environment.env_snapshot_hash \
             WHERE run_environment.run_id=?",
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(environment_snapshot).transpose()
    }

    /// Most-recent execution_log row in `frame_id` whose files_written contains `path`.
    pub async fn find_provenance_by_path(
        &self,
        frame_id: &str,
        path: &str,
    ) -> Result<Option<ExecLog>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.find_provenance_by_path(frame_id, path)).await;
        }
        // Substring prefilter pushed into SQL so we don't fetch and JSON-parse
        // every row in the frame. The needle is the path's JSON encoding
        // (quotes included) because that's the byte form stored in the column —
        // matching the raw path would miss e.g. backslashes stored as `\\`.
        // The exact match below drops false positives (`a.csv` in `data.csv`,
        // LIKE's ASCII case folding), so the prefilter only ever over-selects.
        let needle = serde_json::to_string(path).unwrap_or_default();
        let escaped = needle
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let rows = sqlx::query(
            "SELECT id,frame_id,cell_index,tool,language,source,stdout,stderr,exit_status,\
             wall_s,files_written,files_read,env_hash FROM execution_log \
             WHERE frame_id=? AND files_written LIKE '%' || ? || '%' ESCAPE '\\' \
             ORDER BY created_at DESC, cell_index DESC",
        )
        .bind(frame_id)
        .bind(&escaped)
        .fetch_all(&self.pool)
        .await?;
        for r in rows {
            let fw: String = r.try_get("files_written")?;
            let written: Vec<String> = serde_json::from_str(&fw).unwrap_or_default();
            if written.iter().any(|p| p == path) {
                return Ok(Some(exec_log_from_row(&r)?));
            }
        }
        Ok(None)
    }

    /// Union of every path written by any cell in the frame (marks linkable inputs).
    pub async fn frame_written_paths(
        &self,
        frame_id: &str,
    ) -> Result<std::collections::HashSet<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.frame_written_paths(frame_id)).await;
        }
        let rows = sqlx::query("SELECT files_written FROM execution_log WHERE frame_id=?")
            .bind(frame_id)
            .fetch_all(&self.pool)
            .await?;
        let mut set = std::collections::HashSet::new();
        for r in rows {
            let fw: String = r.try_get("files_written")?;
            if let Ok(v) = serde_json::from_str::<Vec<String>>(&fw) {
                set.extend(v);
            }
        }
        Ok(set)
    }
}

#[cfg(test)]
mod output_tests {
    use super::*;

    fn cell(id: &str, frame: &str, index: i64, written: &[&str]) -> ExecLog {
        ExecLog {
            id: id.into(),
            frame_id: frame.into(),
            cell_index: index,
            tool: "python".into(),
            language: "python".into(),
            source: format!("# {id}"),
            stdout: String::new(),
            stderr: String::new(),
            exit_status: "ok".into(),
            wall_s: None,
            files_written: written.iter().map(|path| (*path).to_owned()).collect(),
            files_read: vec!["data/counts.csv".into()],
            env_hash: None,
        }
    }

    /// Records a cell as if it ran at `at`, with the content it left.
    async fn record(store: &Store, log: ExecLog, at: i64, left: &[(&str, &str)]) {
        store.insert_execution_log(&log).await.unwrap();
        sqlx::query("UPDATE execution_log SET created_at=? WHERE id=?")
            .bind(at)
            .bind(&log.id)
            .execute(&store.pool)
            .await
            .unwrap();
        let outputs: Vec<ExecutionFile> = left
            .iter()
            .map(|(path, sha256)| ExecutionFile {
                path: (*path).into(),
                sha256: (*sha256).into(),
                size_bytes: 1,
            })
            .collect();
        store
            .record_execution_outputs(&log.id, &outputs)
            .await
            .unwrap();
    }

    async fn store() -> Store {
        let store = Store::open(std::path::Path::new(":memory:")).await.unwrap();
        store.create_project("p", "P", "").await.unwrap();
        store.create_frame("f", "p", "OPERON", "m").await.unwrap();
        store
    }

    #[tokio::test]
    async fn what_a_call_took_from_its_session_is_kept_and_found_by_the_sessions_name() {
        let store = store().await;
        store.create_project("q", "Q", "").await.unwrap();
        store.create_frame("g", "q", "OPERON", "m").await.unwrap();
        // The call that loaded the data wrote no file.
        record(&store, cell("load", "f", 0, &[]), 100, &[]).await;
        record(&store, cell("plot", "f", 1, &["figures/a.png"]), 200, &[]).await;
        let loaded = serde_json::json!({ "call": "boot:1", "sets": ["adata"], "uses": [] });
        let plotted = serde_json::json!({
            "call": "boot:2", "sets": [],
            "uses": [{ "name": "adata", "calls": ["boot:1"], "complete": true }],
        });
        store
            .record_execution_session("load", &loaded)
            .await
            .unwrap();
        store
            .record_execution_session("plot", &plotted)
            .await
            .unwrap();

        assert_eq!(
            store.session_of_execution("plot").await.unwrap(),
            Some(plotted)
        );
        assert_eq!(store.session_of_execution("unknown").await.unwrap(), None);
        // From the figure's call to the one that loaded what it used.
        let source = store
            .execution_of_session_call("p", "boot:1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(source.log.id, "load");
        assert!(source.log.files_written.is_empty());
        assert_eq!(source.created_at, 100);
        // Another project's session is another one, whatever it calls its calls.
        assert!(store
            .execution_of_session_call("q", "boot:1")
            .await
            .unwrap()
            .is_none());
        assert!(store
            .execution_of_session_call("p", "boot:9")
            .await
            .unwrap()
            .is_none());

        // Said again for the same call, the later word stands; without the
        // session's name for the call there is nothing to find it by.
        let again = serde_json::json!({ "call": "boot:1", "sets": ["adata", "genes"] });
        store
            .record_execution_session("load", &again)
            .await
            .unwrap();
        assert_eq!(
            store.session_of_execution("load").await.unwrap(),
            Some(again)
        );
        assert!(store
            .record_execution_session("plot", &serde_json::json!({ "sets": [] }))
            .await
            .is_err());

        // It goes with its execution.
        sqlx::query("DELETE FROM execution_log WHERE id='load'")
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(store.session_of_execution("load").await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_inputs_are_those_of_the_last_execution_that_left_the_content() {
        let store = store().await;
        let same = "a".repeat(64);
        let input = |sha: &str| ExecutionFile {
            path: "data/counts.csv".into(),
            sha256: sha.repeat(64),
            size_bytes: 1,
        };
        for (id, index, sha) in [("one", 0, "b"), ("two", 1, "c")] {
            record(
                &store,
                cell(id, "f", index, &["a.png"]),
                10 + index,
                &[("a.png", &same)],
            )
            .await;
            store
                .record_execution_inputs(id, &[input(sha)])
                .await
                .unwrap();
        }
        let inputs = |path: &'static str, sha: String| {
            let store = store.clone();
            async move {
                store
                    .inputs_of_execution_result("p", path, &sha)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(inputs("a.png", same.clone()).await, [input("c")]);
        // Nothing is said of other content or another file.
        assert!(inputs("a.png", "d".repeat(64)).await.is_empty());
        assert!(inputs("b.png", same.clone()).await.is_empty());
        sqlx::query("DELETE FROM execution_log WHERE id='two'")
            .execute(&store.pool)
            .await
            .unwrap();
        assert_eq!(inputs("a.png", same).await, [input("b")]);

        // What a file held before the execution wrote it again stays with the
        // execution, but is nothing that could have changed since.
        let drawn = "e".repeat(64);
        record(
            &store,
            cell("three", "f", 2, &["b.png", "cells.h5ad"]),
            20,
            &[("b.png", &drawn)],
        )
        .await;
        let cells = ExecutionFile {
            path: "cells.h5ad".into(),
            ..input("f")
        };
        store
            .record_execution_inputs("three", &[cells.clone(), input("b")])
            .await
            .unwrap();
        assert_eq!(inputs("b.png", drawn).await, [input("b")]);
        assert_eq!(
            store.inputs_of_execution("three").await.unwrap(),
            [cells, input("b")]
        );
    }

    #[test]
    fn logical_keys_of_one_file_name_one_path() {
        assert_eq!(
            workspace_path_of("path:figures/a.png"),
            Some("figures/a.png")
        );
        assert_eq!(
            workspace_path_of("source:figures/a.png"),
            Some("figures/a.png")
        );
        assert_eq!(workspace_path_of("source:/elsewhere/a.png"), None);
        assert_eq!(workspace_path_of("source:C:/elsewhere/a.png"), None);
        assert_eq!(workspace_path_of("figure:main"), None);
        assert_eq!(workspace_path_of("path:"), None);
    }

    #[tokio::test]
    async fn the_content_names_the_execution_even_after_the_file_was_made_again() {
        let store = store().await;
        let path = "figures/a.png";
        let (one, two, edited) = ("1".repeat(64), "2".repeat(64), "3".repeat(64));
        record(&store, cell("first", "f", 1, &[path]), 100, &[(path, &one)]).await;
        record(
            &store,
            cell("second", "f", 2, &[path]),
            200,
            &[(path, &two)],
        )
        .await;

        let made = |checksum: &str, at| {
            let (store, checksum) = (store.clone(), checksum.to_owned());
            async move {
                store
                    .producing_execution("p", path, Some(&checksum), at)
                    .await
                    .unwrap()
                    .map(|found| (found.log.id, found.content_matched))
            }
        };
        assert_eq!(made(&one, 300).await, Some(("first".into(), true)));
        assert_eq!(made(&two, 300).await, Some(("second".into(), true)));
        // Both are known to have left something else, so neither is named.
        assert_eq!(made(&edited, 300).await, None);
        assert!(store
            .producing_execution("p", "figures/b.png", Some(&one), 300)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn without_kept_content_the_last_execution_before_the_file_is_only_likely() {
        let store = store().await;
        let path = "figures/a.png";
        record(&store, cell("old", "f", 1, &[path]), 1_000, &[]).await;
        record(&store, cell("later", "f", 2, &[path]), 1_020, &[]).await;
        let found = store
            .producing_execution("p", path, Some("one"), 1_010)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.log.id, "old");
        assert!(!found.content_matched);
        assert!(store
            .producing_execution("p", path, Some("one"), 500)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn the_last_writer_before_a_moment_is_named_with_what_it_left() {
        let store = store().await;
        let path = "results/de.csv";
        let kept = "1".repeat(64);
        record(
            &store,
            cell("first", "f", 1, &[path]),
            100,
            &[(path, &kept)],
        )
        .await;
        record(&store, cell("second", "f", 2, &[path]), 200, &[]).await;

        let writer = |before, skip: &[&str]| {
            let store = store.clone();
            let skip: Vec<String> = skip.iter().map(|id| (*id).to_owned()).collect();
            async move {
                store
                    .last_writer("p", path, before, &skip)
                    .await
                    .unwrap()
                    .map(|found| (found.log.id, found.left))
            }
        };
        assert_eq!(
            writer(150, &[]).await,
            Some(("first".into(), Some(kept.clone())))
        );
        // The later one kept nothing of what it left.
        assert_eq!(writer(300, &[]).await, Some(("second".into(), None)));
        assert_eq!(
            writer(300, &["second"]).await,
            Some(("first".into(), Some(kept)))
        );
        assert_eq!(writer(50, &[]).await, None);
        // One that ran after the execution asking, in the same second.
        record(&store, cell("third", "f", 3, &[path]), 200, &[]).await;
        assert_eq!(writer(200, &[]).await, Some(("third".into(), None)));
        assert_eq!(
            writer(200, &["second"]).await,
            Some(("first".into(), Some("1".repeat(64))))
        );
        assert!(store
            .last_writer("p", "results/other.csv", 300, &[])
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn written_files_are_listed_once_under_the_conversation_that_wrote_them_last() {
        let store = store().await;
        store.create_frame("g", "p", "OPERON", "m").await.unwrap();
        store
            .append_message("g", 1, &wisp_llm::Message::user("Draw the survival curve"))
            .await
            .unwrap();
        record(&store, cell("one", "f", 1, &["a.png", "b.csv"]), 100, &[]).await;
        record(&store, cell("two", "g", 1, &["a.png"]), 200, &[]).await;
        let files = store.files_written_in_project("p").await.unwrap();
        let listed: Vec<(&str, &str, i64)> = files
            .iter()
            .map(|file| (file.path.as_str(), file.frame_id.as_str(), file.written_at))
            .collect();
        assert_eq!(listed, [("a.png", "g", 200), ("b.csv", "f", 100)]);
        // A conversation nobody named is called by its first message.
        assert_eq!(
            files[0].conversation.as_deref(),
            Some("Draw the survival curve")
        );
        let found = store
            .producing_execution("p", "a.png", None, 300)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            found.conversation.as_deref(),
            Some("Draw the survival curve")
        );
    }
}
