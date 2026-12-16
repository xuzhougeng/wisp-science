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
        env_hash: row.try_get("env_hash").ok(),
    })
}

/// The content one execution left in one of the files it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionOutput {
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

/// One file the project's conversations wrote, at the last execution that
/// wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenFile {
    pub path: String,
    pub frame_id: String,
    pub conversation: Option<String>,
    pub written_at: i64,
}

/// An execution is recorded a little after it finished (its environment may
/// be captured first), so a file it made can be registered before it.
const RECORDING_DELAY_SECS: i64 = 180;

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
        outputs: &[ExecutionOutput],
    ) -> Result<()> {
        if outputs.is_empty() {
            return Ok(());
        }
        if let Some(store) = self
            .route_entity("execution_log", "id", execution_id)
            .await?
        {
            return Box::pin(store.record_execution_outputs(execution_id, outputs)).await;
        }
        let mut tx = self.begin_write().await?;
        for output in outputs {
            sqlx::query(
                "INSERT INTO execution_outputs(execution_id,path,sha256,size_bytes) \
                 VALUES(?,?,?,?) \
                 ON CONFLICT(execution_id,path) DO UPDATE SET \
                   sha256=excluded.sha256,size_bytes=excluded.size_bytes",
            )
            .bind(execution_id)
            .bind(&output.path)
            .bind(&output.sha256)
            .bind(output.size_bytes)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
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
        // See `find_provenance_by_path` for the substring prefilter.
        let needle = serde_json::to_string(path).unwrap_or_default();
        let escaped = needle
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let rows = sqlx::query(
            "SELECT e.id,e.files_written,e.created_at,o.path AS output_path,o.sha256 \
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
        struct Candidate {
            id: String,
            created_at: i64,
            /// The content it left at `path`, when that was kept.
            left: Option<String>,
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        for row in &rows {
            let id: String = row.try_get("id")?;
            let left = match row.try_get::<Option<String>, _>("output_path")? {
                Some(output) if same_workspace_path(&output, path) => {
                    row.try_get::<Option<String>, _>("sha256")?
                }
                _ => None,
            };
            // One row per kept output of an execution, together.
            if let Some(known) = candidates.last_mut().filter(|known| known.id == id) {
                known.left = known.left.take().or(left);
                continue;
            }
            let written: String = row.try_get("files_written")?;
            let written: Vec<String> = serde_json::from_str(&written).unwrap_or_default();
            if written.iter().any(|file| same_workspace_path(file, path)) {
                candidates.push(Candidate {
                    id,
                    created_at: row.try_get("created_at")?,
                    left,
                });
            }
        }
        let exact = checksum.and_then(|checksum| {
            candidates
                .iter()
                .find(|found| found.left.as_deref() == Some(checksum))
        });
        let (found, content_matched) = match exact {
            Some(found) => (found, true),
            None => {
                let Some(found) = candidates.iter().find(|found| {
                    found.left.is_none()
                        && found.created_at <= registered_at.saturating_add(RECORDING_DELAY_SECS)
                }) else {
                    return Ok(None);
                };
                (found, false)
            }
        };
        let row = sqlx::query(
            "SELECT e.*,f.title AS conversation FROM execution_log e \
             JOIN frames f ON f.id=e.frame_id WHERE e.id=?",
        )
        .bind(&found.id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(ProducingExecution {
            conversation: row
                .try_get::<Option<String>, _>("conversation")?
                .filter(|title| !title.trim().is_empty()),
            created_at: found.created_at,
            content_matched,
            log: exec_log_from_row(&row)?,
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
            "SELECT e.frame_id,e.files_written,e.created_at,f.title AS conversation \
             FROM execution_log e JOIN frames f ON f.id=e.frame_id \
             WHERE f.project_id=? AND f.exploration_id IS NULL AND e.files_written<>'[]' \
             ORDER BY e.created_at DESC,e.cell_index DESC,e.id",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut seen = std::collections::HashSet::new();
        let mut files = Vec::new();
        for row in rows {
            let written: String = row.try_get("files_written")?;
            let written: Vec<String> = serde_json::from_str(&written).unwrap_or_default();
            for path in written {
                if seen.insert(path.clone()) {
                    files.push(WrittenFile {
                        path,
                        frame_id: row.try_get("frame_id")?,
                        conversation: row
                            .try_get::<Option<String>, _>("conversation")?
                            .filter(|title| !title.trim().is_empty()),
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

    pub async fn record_env_snapshot(
        &self,
        hash: &str,
        env_name: Option<&str>,
        packages_json: &str,
    ) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT OR IGNORE INTO env_snapshots(hash,env_name,packages_json,created_at) VALUES(?,?,?,?)",
        )
        .bind(hash).bind(env_name).bind(packages_json).bind(now)
        .execute(&self.pool).await?;
        Ok(())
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
        let (snapshot_json, hash) = canonical_json_sha256(snapshot);
        let packages_json = snapshot
            .get("packages")
            .map(canonical_json)
            .unwrap_or_else(|| "[]".into());
        let now = chrono::Utc::now().timestamp();
        let mut tx = self.begin_write().await?;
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
        .execute(&mut *tx)
        .await?;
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
        row.map(|row| {
            Ok(EnvironmentSnapshot {
                hash: row.try_get("hash")?,
                env_name: row.try_get("env_name")?,
                packages_json: row.try_get("packages_json")?,
                snapshot_json: row.try_get("snapshot_json")?,
                hash_algorithm: row.try_get("hash_algorithm")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .transpose()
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
