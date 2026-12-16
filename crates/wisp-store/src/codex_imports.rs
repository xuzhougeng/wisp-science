//! Mapping between imported Codex CLI rollouts and Wisp frames (#464).
//! Keyed by the Codex thread id so re-imports are idempotent. Deliberately
//! not `acp_sessions`: that binding routes a frame's sends through the ACP
//! runtime and blocks rewind, which must not happen to imported transcripts.

use super::context_epochs::HEAD_EPOCH_ROWS;
use super::Store;
use anyhow::Result;
use std::collections::HashMap;

/// Where an imported Codex or Claude Code conversation came from, and the
/// saved result summary drawn from it. Everything past `source_path` is absent
/// for conversations imported before the origin was recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct ExternalSessionOrigin {
    pub frame_id: String,
    /// The transcript path; prefixed with `<context id>:` unless it is local.
    pub source_path: String,
    pub context_id: Option<String>,
    pub cwd: Option<String>,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
    /// The `wisp-handoff:` marker the conversation carried, if any.
    pub handoff_id: Option<String>,
    /// Host-defined JSON of the model-written result summary.
    pub result_json: Option<String>,
}

impl Store {
    /// The frame a Codex rollout was already imported into, if any.
    pub async fn find_codex_import(&self, codex_session_id: &str) -> Result<Option<String>> {
        if let Some(store) = self
            .route_entity("codex_imports", "codex_session_id", codex_session_id)
            .await?
        {
            return Box::pin(store.find_codex_import(codex_session_id)).await;
        }
        Ok(
            sqlx::query_scalar("SELECT frame_id FROM codex_imports WHERE codex_session_id=?")
                .bind(codex_session_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Rollouts imported into `project_id`, by import key: the frame and its
    /// model-visible message count. One query for a whole import listing
    /// instead of routed lookups per listed rollout.
    pub async fn codex_imports_in_project(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, (String, i64)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.codex_imports_in_project(project_id)).await;
        }
        let rows: Vec<(String, String, i64)> = sqlx::query_as(&format!(
            "SELECT ci.codex_session_id, ci.frame_id, \
             (SELECT COUNT(*) FROM messages m WHERE m.frame_id=ci.frame_id AND {HEAD_EPOCH_ROWS}) \
             FROM codex_imports ci JOIN frames fr ON fr.id=ci.frame_id WHERE fr.project_id=?"
        ))
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(key, frame, count)| (key, (frame, count)))
            .collect())
    }

    /// The imported frame and last source timestamp per key. Background
    /// discovery only needs these two fields, not message counts or summaries.
    pub async fn codex_import_checkpoints(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, (String, Option<i64>)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.codex_import_checkpoints(project_id)).await;
        }
        let rows: Vec<(String, String, Option<i64>)> = sqlx::query_as(
            "SELECT ci.codex_session_id, ci.frame_id, ci.ended_at_ms \
             FROM codex_imports ci JOIN frames fr ON fr.id=ci.frame_id WHERE fr.project_id=?",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(key, frame, end)| (key, (frame, end)))
            .collect())
    }

    /// Record (or refresh) the rollout → frame mapping after an import.
    pub async fn record_codex_import(
        &self,
        codex_session_id: &str,
        frame_id: &str,
        source_path: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.record_codex_import(codex_session_id, frame_id, source_path))
                .await;
        }
        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO codex_imports(codex_session_id,frame_id,source_path,created_at,updated_at) \
             VALUES(?,?,?,?,?) \
             ON CONFLICT(codex_session_id) DO UPDATE SET \
             frame_id=excluded.frame_id, source_path=excluded.source_path, \
             updated_at=excluded.updated_at",
        )
        .bind(codex_session_id)
        .bind(frame_id)
        .bind(source_path)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Save what the source transcript says about itself. Never touches the
    /// result summary: that stays until a new one is written.
    pub async fn record_external_session_origin(
        &self,
        origin: &ExternalSessionOrigin,
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", &origin.frame_id).await? {
            return Box::pin(store.record_external_session_origin(origin)).await;
        }
        sqlx::query(
            "UPDATE codex_imports SET context_id=?, cwd=?, started_at_ms=?, ended_at_ms=?, \
             handoff_id=? WHERE frame_id=?",
        )
        .bind(&origin.context_id)
        .bind(&origin.cwd)
        .bind(origin.started_at_ms)
        .bind(origin.ended_at_ms)
        .bind(&origin.handoff_id)
        .bind(&origin.frame_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The origin of an imported conversation; `None` for any other one.
    pub async fn external_session_origin(
        &self,
        frame_id: &str,
    ) -> Result<Option<ExternalSessionOrigin>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.external_session_origin(frame_id)).await;
        }
        // A frame can hold a legacy key next to its project-scoped one.
        Ok(sqlx::query_as(
            "SELECT frame_id,source_path,context_id,cwd,started_at_ms,ended_at_ms,handoff_id,\
             result_json FROM codex_imports WHERE frame_id=? \
             ORDER BY updated_at DESC, (context_id IS NULL) LIMIT 1",
        )
        .bind(frame_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Replace the saved result summary. False when the conversation was not
    /// imported (or is gone).
    pub async fn save_external_session_result(
        &self,
        frame_id: &str,
        result_json: &str,
    ) -> Result<bool> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.save_external_session_result(frame_id, result_json)).await;
        }
        let updated = sqlx::query("UPDATE codex_imports SET result_json=? WHERE frame_id=?")
            .bind(result_json)
            .bind(frame_id)
            .execute(&self.pool)
            .await?;
        Ok(updated.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CODEX_IMPORTS_MIGRATION;

    async fn store_with_frame() -> (Store, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "wisp_store_codex_imports_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = Store::open(&path).await.unwrap();
        store
            .create_project("p", "Project", "/workspace")
            .await
            .unwrap();
        store.create_frame("f1", "p", "Codex", "m").await.unwrap();
        (store, path)
    }

    #[tokio::test]
    async fn codex_import_round_trips_and_cascades_on_delete() {
        let (store, path) = store_with_frame().await;
        assert_eq!(store.find_codex_import("codex-1").await.unwrap(), None);
        store
            .record_codex_import("codex-1", "f1", "/tmp/rollout.jsonl")
            .await
            .unwrap();
        assert_eq!(
            store.find_codex_import("codex-1").await.unwrap(),
            Some("f1".to_string())
        );
        // Upsert keeps a single row per Codex thread.
        store
            .record_codex_import("codex-1", "f1", "/tmp/rollout2.jsonl")
            .await
            .unwrap();
        assert_eq!(
            store.find_codex_import("codex-1").await.unwrap(),
            Some("f1".to_string())
        );

        // Deleting the Wisp session frees the Codex id for re-import.
        store.delete_session("f1", "p").await.unwrap();
        assert_eq!(store.find_codex_import("codex-1").await.unwrap(), None);
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn project_listing_returns_only_that_projects_imports_with_counts() {
        let (store, path) = store_with_frame().await;
        store.create_project("q", "Other", "/other").await.unwrap();
        store.create_frame("f2", "q", "Codex", "m").await.unwrap();
        store
            .append_message("f1", 1, &wisp_llm::Message::user("hi"))
            .await
            .unwrap();
        store
            .append_message("f1", 2, &wisp_llm::Message::assistant("hello"))
            .await
            .unwrap();
        store
            .record_codex_import("codex-1", "f1", "/a")
            .await
            .unwrap();
        store
            .record_codex_import("codex-2", "f2", "/b")
            .await
            .unwrap();

        let imports = store.codex_imports_in_project("p").await.unwrap();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports["codex-1"], ("f1".to_string(), 2));
        assert_eq!(
            imports["codex-1"].1,
            store.message_count("f1").await.unwrap()
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn origin_and_result_summary_survive_a_reimport() {
        let (store, path) = store_with_frame().await;
        assert!(store.external_session_origin("f1").await.unwrap().is_none());
        assert!(!store
            .save_external_session_result("f1", "{}")
            .await
            .unwrap());
        store
            .record_codex_import("codex-1", "f1", "ssh:gpu:/home/me/rollout.jsonl")
            .await
            .unwrap();
        // A row from before the origin was recorded still reads back.
        let legacy = store.external_session_origin("f1").await.unwrap().unwrap();
        assert_eq!(legacy.source_path, "ssh:gpu:/home/me/rollout.jsonl");
        assert_eq!(legacy.context_id, None);

        let origin = ExternalSessionOrigin {
            frame_id: "f1".into(),
            source_path: legacy.source_path,
            context_id: Some("ssh:gpu".into()),
            cwd: Some("/work".into()),
            started_at_ms: Some(1),
            ended_at_ms: Some(2),
            handoff_id: Some("abc".into()),
            result_json: None,
        };
        store.record_external_session_origin(&origin).await.unwrap();
        assert!(store
            .save_external_session_result("f1", r#"{"goal":"g"}"#)
            .await
            .unwrap());
        // A later import refreshes the mapping and origin, not the summary.
        store
            .record_codex_import("codex-1", "f1", "ssh:gpu:/home/me/rollout.jsonl")
            .await
            .unwrap();
        store
            .record_external_session_origin(&ExternalSessionOrigin {
                ended_at_ms: Some(9),
                ..origin.clone()
            })
            .await
            .unwrap();
        let saved = store.external_session_origin("f1").await.unwrap().unwrap();
        assert_eq!(saved.ended_at_ms, Some(9));
        assert_eq!(saved.handoff_id.as_deref(), Some("abc"));
        assert_eq!(saved.result_json.as_deref(), Some(r#"{"goal":"g"}"#));
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn origin_migration_is_idempotent_and_drops_stale_codex_counts() {
        check_codex_cache_upgrade(crate::EXTERNAL_SESSION_ORIGINS_MIGRATION).await;
    }

    #[tokio::test]
    async fn thread_cache_upgrade_only_evicts_codex_discovery_once() {
        check_codex_cache_upgrade(crate::CODEX_THREAD_CACHE_MIGRATION).await;
    }

    async fn check_codex_cache_upgrade(migration: &str) {
        let (store, path) = store_with_frame().await;
        store
            .record_codex_import("keep", "f1", "/keep.jsonl")
            .await
            .unwrap();
        for provider in ["codex", "claude"] {
            store
                .replace_external_session_cache(
                    "local",
                    provider,
                    &[crate::ExternalSessionCacheRecord {
                        source_id: "local".into(),
                        provider: provider.into(),
                        source_path: format!("/{provider}.jsonl"),
                        file_size: 1,
                        modified_at_ms: 1,
                        session_id: provider.into(),
                        title: "t".into(),
                        cwd: "/w".into(),
                        message_count: 2,
                        created_at_ms: 1,
                        last_active_at_ms: 1,
                        changed_since_import: false,
                    }],
                )
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
            .bind(migration)
            .execute(&store.pool)
            .await
            .unwrap();
        drop(store);
        let reopened = Store::open(&path).await.unwrap();
        for (provider, left) in [("codex", 0), ("claude", 1)] {
            assert_eq!(
                reopened
                    .list_external_session_cache("local", provider)
                    .await
                    .unwrap()
                    .len(),
                left
            );
        }
        assert_eq!(
            reopened.find_codex_import("keep").await.unwrap().as_deref(),
            Some("f1")
        );
        let mut rebuilt = reopened
            .list_external_session_cache("local", "claude")
            .await
            .unwrap()
            .remove(0);
        rebuilt.provider = "codex".into();
        reopened
            .replace_external_session_cache("local", "codex", &[rebuilt.clone()])
            .await
            .unwrap();
        drop(reopened);
        let current = Store::open(&path).await.unwrap();
        assert_eq!(
            current
                .list_external_session_cache("local", "codex")
                .await
                .unwrap(),
            [rebuilt]
        );
        drop(current);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn codex_imports_migration_is_idempotent() {
        let (store, path) = store_with_frame().await;
        store
            .record_codex_import("codex-1", "f1", "/tmp/rollout.jsonl")
            .await
            .unwrap();
        sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
            .bind(CODEX_IMPORTS_MIGRATION)
            .execute(&store.pool)
            .await
            .unwrap();
        drop(store);

        let reopened = Store::open(&path).await.unwrap();
        assert_eq!(
            reopened.find_codex_import("codex-1").await.unwrap(),
            Some("f1".to_string())
        );
        assert!(reopened
            .schema_migrations()
            .await
            .unwrap()
            .contains(&CODEX_IMPORTS_MIGRATION.to_string()));
        drop(reopened);
        let _ = std::fs::remove_file(path);
    }
}
