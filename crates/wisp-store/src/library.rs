use anyhow::{bail, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteRow};
use sqlx::{Row, SqlitePool};
use std::path::Path;

/// App-global, immutable snapshots. This deliberately uses a separate SQLite
/// pool from [`crate::Store`], so project/session cascades cannot delete stars.
#[derive(Clone)]
pub struct LibraryStore {
    pool: SqlitePool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub language: Option<String>,
    pub code: String,
    pub content_type: Option<String>,
    pub source_project_id: String,
    pub source_project_name: String,
    pub source_session_id: String,
    pub source_session_title: String,
    pub source_path: Option<String>,
    pub created_at: i64,
}

/// Lightweight row for Library lists and star state. Full code/text stays out
/// of the WebView until the active session or an opened detail asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryItemSummary {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub language: Option<String>,
    pub code_preview: String,
    pub source_project_id: String,
    pub source_project_name: String,
    pub source_session_id: String,
    pub source_session_title: String,
    pub source_path: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct LibraryItemDetail {
    pub item: LibraryItem,
    pub content: Option<Vec<u8>>,
}

/// One immutable version of a library item's code. The item row itself is the
/// implicit version 1 (`id` equals the item id, `origin` is "original"); edits
/// are append-only rows in `library_item_versions`, so the starred snapshot can
/// never drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryItemVersion {
    pub id: String,
    pub item_id: String,
    pub version_number: i64,
    pub parent_version_id: Option<String>,
    pub language: Option<String>,
    pub code: String,
    pub origin: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewLibraryItem {
    pub kind: String,
    pub title: String,
    pub language: Option<String>,
    pub code: String,
    pub content_type: Option<String>,
    pub content: Option<Vec<u8>>,
    pub source_project_id: String,
    pub source_project_name: String,
    pub source_session_id: String,
    pub source_session_title: String,
    pub source_path: Option<String>,
}

/// One saved item with every column a library keeps for it, and its saved
/// edits, so it can be carried from one library into another as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRecord {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub language: Option<String>,
    pub code: String,
    pub content_type: Option<String>,
    /// A figure's picture, kept in the library itself.
    pub content: Option<Vec<u8>>,
    pub content_sha256: String,
    pub source_project_id: String,
    pub source_project_name: String,
    pub source_session_id: String,
    pub source_session_title: String,
    pub source_path: Option<String>,
    pub source_key: String,
    pub created_at: i64,
    /// Its saved edits in order; the item as it was saved is version 1.
    pub edits: Vec<LibraryItemVersion>,
}

impl LibraryRecord {
    /// A library can hold it: a kind it knows, and a picture exactly when
    /// it is a figure.
    pub fn fits(&self) -> bool {
        match self.kind.as_str() {
            "figure" => self.content.is_some(),
            "code" | "text" => self.content.is_none(),
            _ => false,
        }
    }
}

/// The most code one saved version holds, in bytes.
pub const CODE_LIMIT: usize = 2 * 1024 * 1024;

const LIBRARY_ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS library_items (\
     id TEXT PRIMARY KEY, \
     kind TEXT NOT NULL CHECK(kind IN ('code','figure','text')), \
     title TEXT NOT NULL, language TEXT, code TEXT NOT NULL DEFAULT '', \
     content_type TEXT, content_blob BLOB, content_sha256 TEXT NOT NULL, \
     source_project_id TEXT NOT NULL, source_project_name TEXT NOT NULL, \
     source_session_id TEXT NOT NULL, source_session_title TEXT NOT NULL, \
     source_path TEXT, source_key TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL, \
     CHECK((kind IN ('code','text') AND content_blob IS NULL) OR \
           (kind='figure' AND content_blob IS NOT NULL)))";

impl LibraryStore {
    pub async fn maintain_daily_backups(&self) {
        if let Err(error) = super::upgrade_backup::daily_copy(&self.pool, &self.pool, None).await {
            tracing::warn!(%error, "Daily library backup failed");
        }
    }

    pub async fn open(path: &Path) -> Result<Self> {
        // The library records no migration names yet, so any recorded name
        // came from a newer build.
        super::schema_guard::refuse_newer_schema(path, super::DatabaseKind::Library, &[]).await?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            // Wait for the WAL write lock instead of failing a concurrent writer
            // with SQLITE_BUSY (default timeout is 0). See Store::open.
            .busy_timeout(std::time::Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await?;
        sqlx::query("PRAGMA journal_mode=WAL")
            .execute(&pool)
            .await?;
        super::upgrade_backup::before_migration(&pool, &pool, None).await;
        // Older databases baked `kind IN ('code','figure')` into a CHECK
        // constraint; SQLite cannot alter it in place, so rebuild once.
        let existing_ddl: Option<String> = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='library_items'",
        )
        .fetch_optional(&pool)
        .await?;
        if existing_ddl.is_some_and(|ddl| !ddl.contains("'text'")) {
            let mut tx = pool.begin().await?;
            sqlx::query("ALTER TABLE library_items RENAME TO library_items_legacy")
                .execute(&mut *tx)
                .await?;
            sqlx::query(LIBRARY_ITEMS_DDL).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO library_items SELECT * FROM library_items_legacy")
                .execute(&mut *tx)
                .await?;
            sqlx::query("DROP TABLE library_items_legacy")
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        sqlx::query(LIBRARY_ITEMS_DDL).execute(&pool).await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS ix_library_items_created \
             ON library_items(created_at DESC)",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS library_item_versions (\
             id TEXT PRIMARY KEY, item_id TEXT NOT NULL, \
             version_number INTEGER NOT NULL, parent_version_id TEXT, \
             language TEXT, code TEXT NOT NULL, origin TEXT NOT NULL, \
             created_at INTEGER NOT NULL, UNIQUE(item_id, version_number))",
        )
        .execute(&pool)
        .await?;
        super::upgrade_backup::migrated(&pool).await?;
        Ok(Self { pool })
    }

    /// Insert once for a logical source. Re-starring the same code cell,
    /// text excerpt, or figure path returns its original immutable snapshot.
    pub async fn insert(&self, item: NewLibraryItem) -> Result<LibraryItem> {
        if !matches!(item.kind.as_str(), "code" | "figure" | "text") {
            bail!("unsupported library item kind: {}", item.kind);
        }
        if item.title.trim().is_empty() {
            bail!("library item title is required");
        }
        if item.kind != "figure" && item.content.is_some() {
            bail!("only figure library items can contain a binary snapshot");
        }
        if item.kind == "figure" && item.content.is_none() {
            bail!("figure library items require a binary snapshot");
        }

        let content_hash = if let Some(content) = item.content.as_deref() {
            hex::encode(Sha256::digest(content))
        } else {
            let mut hasher = Sha256::new();
            hasher.update(item.language.as_deref().unwrap_or_default().as_bytes());
            hasher.update([0]);
            hasher.update(item.code.as_bytes());
            hex::encode(hasher.finalize())
        };
        let source_key = if item.kind == "figure" {
            format!(
                "figure\0{}\0{}\0{}",
                item.source_project_id,
                item.source_session_id,
                item.source_path.as_deref().unwrap_or_default()
            )
        } else if let Some(path) = item.source_path.as_ref().filter(|_| item.kind == "text") {
            format!(
                "file-text\0{}\0{}\0{}\0{}",
                item.source_project_id, item.source_session_id, path, content_hash
            )
        } else {
            format!(
                "{}\0{}\0{}\0{}",
                item.kind, item.source_project_id, item.source_session_id, content_hash
            )
        };
        let id = uuid::Uuid::new_v4().to_string();
        let created_at = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO library_items(\
             id,kind,title,language,code,content_type,content_blob,content_sha256,\
             source_project_id,source_project_name,source_session_id,source_session_title,\
             source_path,source_key,created_at) \
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(source_key) DO NOTHING",
        )
        .bind(id)
        .bind(&item.kind)
        .bind(item.title.trim())
        .bind(&item.language)
        .bind(&item.code)
        .bind(&item.content_type)
        .bind(&item.content)
        .bind(content_hash)
        .bind(&item.source_project_id)
        .bind(&item.source_project_name)
        .bind(&item.source_session_id)
        .bind(&item.source_session_title)
        .bind(&item.source_path)
        .bind(&source_key)
        .bind(created_at)
        .execute(&self.pool)
        .await?;

        self.get_by_source_key(&source_key)
            .await?
            .map(|detail| detail.item)
            .ok_or_else(|| anyhow::anyhow!("failed to read inserted library item"))
    }

    pub async fn list(&self) -> Result<Vec<LibraryItem>> {
        let rows = sqlx::query(
            "SELECT id,kind,title,language,code,content_type,source_project_id,\
             source_project_name,source_session_id,source_session_title,source_path,created_at \
             FROM library_items ORDER BY created_at DESC,rowid DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_item).collect()
    }

    pub async fn list_summaries(&self) -> Result<Vec<LibraryItemSummary>> {
        let rows = sqlx::query(
            "SELECT id,kind,title,language,substr(code,1,512) AS code_preview,\
             source_project_id,source_project_name,source_session_id,source_session_title,\
             source_path,created_at FROM library_items ORDER BY created_at DESC,rowid DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_summary).collect()
    }

    pub async fn search_summaries(
        &self,
        query: &str,
        kind: Option<&str>,
    ) -> Result<Vec<LibraryItemSummary>> {
        let kind = kind.filter(|kind| matches!(*kind, "code" | "figure" | "text"));
        let rows = sqlx::query(
            "SELECT id,kind,title,language,substr(code,1,512) AS code_preview,\
             source_project_id,source_project_name,source_session_id,source_session_title,\
             source_path,created_at FROM library_items \
             WHERE (? IS NULL OR kind=?) AND (\
               instr(lower(title),lower(?))>0 OR instr(lower(code),lower(?))>0 OR \
               instr(lower(source_project_name),lower(?))>0 OR \
               instr(lower(source_session_title),lower(?))>0) \
             ORDER BY created_at DESC,rowid DESC",
        )
        .bind(kind)
        .bind(kind)
        .bind(query)
        .bind(query)
        .bind(query)
        .bind(query)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_summary).collect()
    }

    pub async fn list_for_session(&self, session_id: &str) -> Result<Vec<LibraryItem>> {
        let rows = sqlx::query(
            "SELECT id,kind,title,language,code,content_type,source_project_id,\
             source_project_name,source_session_id,source_session_title,source_path,created_at \
             FROM library_items WHERE source_session_id=? ORDER BY created_at DESC,rowid DESC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_item).collect()
    }

    pub async fn get(&self, id: &str) -> Result<Option<LibraryItemDetail>> {
        let row = sqlx::query(
            "SELECT id,kind,title,language,code,content_type,source_project_id,\
             source_project_name,source_session_id,source_session_title,source_path,created_at,\
             content_blob FROM library_items WHERE id=?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(row_to_detail).transpose()
    }

    async fn get_by_source_key(&self, key: &str) -> Result<Option<LibraryItemDetail>> {
        let row = sqlx::query(
            "SELECT id,kind,title,language,code,content_type,source_project_id,\
             source_project_name,source_session_id,source_session_title,source_path,created_at,\
             content_blob FROM library_items WHERE source_key=?",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        row.map(row_to_detail).transpose()
    }

    pub async fn delete(&self, id: &str) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM library_item_versions WHERE item_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let deleted = sqlx::query("DELETE FROM library_items WHERE id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
        tx.commit().await?;
        Ok(deleted)
    }

    /// Append a new immutable version for `item_id`. The item row is never
    /// updated. Saving code identical to the current version is a no-op that
    /// returns the current version.
    pub async fn insert_version(
        &self,
        item_id: &str,
        language: Option<String>,
        code: String,
    ) -> Result<LibraryItemVersion> {
        let mut tx = self.pool.begin().await?;
        let item: Option<(Option<String>, String, i64)> =
            sqlx::query_as("SELECT language, code, created_at FROM library_items WHERE id=?")
                .bind(item_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(item) = item else {
            bail!("library item not found: {item_id}");
        };
        let head: Option<(String, i64, Option<String>, Option<String>, String, i64)> =
            sqlx::query_as(
                "SELECT id, version_number, parent_version_id, language, code, created_at \
                 FROM library_item_versions WHERE item_id=? \
                 ORDER BY version_number DESC LIMIT 1",
            )
            .bind(item_id)
            .fetch_optional(&mut *tx)
            .await?;
        let current = match head {
            Some((id, version_number, parent_version_id, language, code, created_at)) => {
                LibraryItemVersion {
                    id,
                    item_id: item_id.to_string(),
                    version_number,
                    parent_version_id,
                    language,
                    code,
                    origin: "edit".into(),
                    created_at,
                }
            }
            None => original_version(item_id, item),
        };
        if current.code == code && current.language == language {
            return Ok(current);
        }
        let version = LibraryItemVersion {
            id: uuid::Uuid::new_v4().to_string(),
            item_id: item_id.to_string(),
            version_number: current.version_number + 1,
            parent_version_id: Some(current.id),
            language,
            code,
            origin: "edit".into(),
            created_at: chrono::Utc::now().timestamp(),
        };
        sqlx::query(
            "INSERT INTO library_item_versions(\
             id,item_id,version_number,parent_version_id,language,code,origin,created_at) \
             VALUES(?,?,?,?,?,?,?,?)",
        )
        .bind(&version.id)
        .bind(&version.item_id)
        .bind(version.version_number)
        .bind(&version.parent_version_id)
        .bind(&version.language)
        .bind(&version.code)
        .bind(&version.origin)
        .bind(version.created_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(version)
    }

    /// Saves an edit of a saved item's code as its next version, as both
    /// desktops do: the code must say something and fit the library, a
    /// text excerpt stays verbatim (it anchors a highlight in its
    /// conversation), and a blank `language` keeps the item's own. Code the
    /// same as the newest version adds nothing and returns that version.
    pub async fn edit_code(
        &self,
        item_id: &str,
        language: Option<String>,
        code: String,
    ) -> Result<LibraryItemVersion> {
        if code.trim().is_empty() {
            bail!("Code is empty");
        }
        if code.len() > CODE_LIMIT {
            bail!("Code is too large to add to the library");
        }
        let Some(detail) = self.get(item_id).await? else {
            bail!("Library item not found");
        };
        if detail.item.kind == "text" {
            bail!("Text excerpts cannot be edited");
        }
        let language = language
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or(detail.item.language);
        self.insert_version(item_id, language, code).await
    }

    /// Nothing is saved in it.
    pub async fn is_empty(&self) -> Result<bool> {
        let any: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_items)")
            .fetch_one(&self.pool)
            .await?;
        Ok(!any)
    }

    /// Every item of the library at `path`, in the order it was saved,
    /// with its edits, read at one moment through a connection that cannot
    /// write: nothing there is changed, and no table is made in a library
    /// older than this one.
    pub async fn read_records(path: &Path) -> Result<Vec<LibraryRecord>> {
        if !path.is_file() {
            bail!("No library at {}", path.display());
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .busy_timeout(std::time::Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        let read = Self::records_in(&pool).await;
        pool.close().await;
        read
    }

    async fn records_in(pool: &SqlitePool) -> Result<Vec<LibraryRecord>> {
        let mut tx = pool.begin().await?;
        let has = |table: &'static str| {
            sqlx::query_scalar::<sqlx::Sqlite, bool>(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
            )
            .bind(table)
        };
        if !has("library_items").fetch_one(&mut *tx).await? {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id,kind,title,language,code,content_type,content_blob,content_sha256,\
             source_project_id,source_project_name,source_session_id,source_session_title,\
             source_path,source_key,created_at FROM library_items ORDER BY rowid",
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut records = Vec::with_capacity(rows.len());
        for row in rows {
            records.push(LibraryRecord {
                id: row.try_get("id")?,
                kind: row.try_get("kind")?,
                title: row.try_get("title")?,
                language: row.try_get("language")?,
                code: row.try_get("code")?,
                content_type: row.try_get("content_type")?,
                content: row.try_get("content_blob")?,
                content_sha256: row.try_get("content_sha256")?,
                source_project_id: row.try_get("source_project_id")?,
                source_project_name: row.try_get("source_project_name")?,
                source_session_id: row.try_get("source_session_id")?,
                source_session_title: row.try_get("source_session_title")?,
                source_path: row.try_get("source_path")?,
                source_key: row.try_get("source_key")?,
                created_at: row.try_get("created_at")?,
                edits: Vec::new(),
            });
        }
        if has("library_item_versions").fetch_one(&mut *tx).await? {
            let edits: Vec<(
                String,
                String,
                i64,
                Option<String>,
                Option<String>,
                String,
                String,
                i64,
            )> = sqlx::query_as(
                "SELECT id,item_id,version_number,parent_version_id,language,code,origin,\
                     created_at FROM library_item_versions ORDER BY item_id, version_number",
            )
            .fetch_all(&mut *tx)
            .await?;
            for (
                id,
                item_id,
                version_number,
                parent_version_id,
                language,
                code,
                origin,
                created_at,
            ) in edits
            {
                if let Some(record) = records.iter_mut().find(|record| record.id == item_id) {
                    record.edits.push(LibraryItemVersion {
                        id,
                        item_id,
                        version_number,
                        parent_version_id,
                        language,
                        code,
                        origin,
                        created_at,
                    });
                }
            }
        }
        tx.commit().await?;
        Ok(records)
    }

    /// Adds items read from another library as they were there: their ids,
    /// times, pictures and edits kept, the edits in their order. One whose
    /// id or source is already here, or that this library could not hold,
    /// is left out, so adding the same items twice adds nothing. Gives the
    /// ids added.
    pub async fn adopt(&self, records: &[LibraryRecord]) -> Result<Vec<String>> {
        let mut tx = self.pool.begin().await?;
        let mut added = Vec::new();
        for record in records.iter().filter(|record| record.fits()) {
            let inserted = sqlx::query(
                "INSERT INTO library_items(\
                 id,kind,title,language,code,content_type,content_blob,content_sha256,\
                 source_project_id,source_project_name,source_session_id,source_session_title,\
                 source_path,source_key,created_at) \
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            )
            .bind(&record.id)
            .bind(&record.kind)
            .bind(&record.title)
            .bind(&record.language)
            .bind(&record.code)
            .bind(&record.content_type)
            .bind(&record.content)
            .bind(&record.content_sha256)
            .bind(&record.source_project_id)
            .bind(&record.source_project_name)
            .bind(&record.source_session_id)
            .bind(&record.source_session_title)
            .bind(&record.source_path)
            .bind(&record.source_key)
            .bind(record.created_at)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                > 0;
            if !inserted {
                continue;
            }
            for edit in &record.edits {
                sqlx::query(
                    "INSERT INTO library_item_versions(\
                     id,item_id,version_number,parent_version_id,language,code,origin,created_at) \
                     VALUES(?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
                )
                .bind(&edit.id)
                .bind(&record.id)
                .bind(edit.version_number)
                .bind(&edit.parent_version_id)
                .bind(&edit.language)
                .bind(&edit.code)
                .bind(&edit.origin)
                .bind(edit.created_at)
                .execute(&mut *tx)
                .await?;
            }
            added.push(record.id.clone());
        }
        tx.commit().await?;
        Ok(added)
    }

    /// Full version history: the implicit original first, then edits in
    /// ascending version order. Empty when the item no longer exists.
    pub async fn list_versions(&self, item_id: &str) -> Result<Vec<LibraryItemVersion>> {
        let item: Option<(Option<String>, String, i64)> =
            sqlx::query_as("SELECT language, code, created_at FROM library_items WHERE id=?")
                .bind(item_id)
                .fetch_optional(&self.pool)
                .await?;
        let Some(item) = item else {
            return Ok(Vec::new());
        };
        let mut out = vec![original_version(item_id, item)];
        let rows: Vec<(String, i64, Option<String>, Option<String>, String, i64)> = sqlx::query_as(
            "SELECT id,version_number,parent_version_id,language,code,created_at \
             FROM library_item_versions WHERE item_id=? ORDER BY version_number ASC",
        )
        .bind(item_id)
        .fetch_all(&self.pool)
        .await?;
        out.extend(rows.into_iter().map(
            |(id, version_number, parent_version_id, language, code, created_at)| {
                LibraryItemVersion {
                    id,
                    item_id: item_id.to_string(),
                    version_number,
                    parent_version_id,
                    language,
                    code,
                    origin: "edit".into(),
                    created_at,
                }
            },
        ));
        Ok(out)
    }
}

fn original_version(
    item_id: &str,
    (language, code, created_at): (Option<String>, String, i64),
) -> LibraryItemVersion {
    LibraryItemVersion {
        id: item_id.to_string(),
        item_id: item_id.to_string(),
        version_number: 1,
        parent_version_id: None,
        language,
        code,
        origin: "original".into(),
        created_at,
    }
}

fn row_to_item(row: SqliteRow) -> Result<LibraryItem> {
    Ok(LibraryItem {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        title: row.try_get("title")?,
        language: row.try_get("language")?,
        code: row.try_get("code")?,
        content_type: row.try_get("content_type")?,
        source_project_id: row.try_get("source_project_id")?,
        source_project_name: row.try_get("source_project_name")?,
        source_session_id: row.try_get("source_session_id")?,
        source_session_title: row.try_get("source_session_title")?,
        source_path: row.try_get("source_path")?,
        created_at: row.try_get("created_at")?,
    })
}

fn row_to_summary(row: SqliteRow) -> Result<LibraryItemSummary> {
    Ok(LibraryItemSummary {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        title: row.try_get("title")?,
        language: row.try_get("language")?,
        code_preview: row.try_get("code_preview")?,
        source_project_id: row.try_get("source_project_id")?,
        source_project_name: row.try_get("source_project_name")?,
        source_session_id: row.try_get("source_session_id")?,
        source_session_title: row.try_get("source_session_title")?,
        source_path: row.try_get("source_path")?,
        created_at: row.try_get("created_at")?,
    })
}

fn row_to_detail(row: SqliteRow) -> Result<LibraryItemDetail> {
    let content = row.try_get("content_blob")?;
    Ok(LibraryItemDetail {
        item: row_to_item(row)?,
        content,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use wisp_llm::Message;

    fn new_item(kind: &str) -> NewLibraryItem {
        NewLibraryItem {
            kind: kind.into(),
            title: if kind == "code" {
                "print(1)".into()
            } else {
                "plot.png".into()
            },
            language: Some("python".into()),
            code: "print(1)".into(),
            content_type: (kind == "figure").then(|| "image/png".into()),
            content: (kind == "figure").then(|| vec![1, 2, 3, 4]),
            source_project_id: "project-1".into(),
            source_project_name: "Project one".into(),
            source_session_id: "session-1".into(),
            source_session_title: "Analysis".into(),
            source_path: (kind == "figure").then(|| "figures/plot.png".into()),
        }
    }

    async fn store() -> LibraryStore {
        let path = std::env::temp_dir()
            .join(format!("wisp-library-test-{}", uuid::Uuid::new_v4()))
            .join("library.sqlite");
        LibraryStore::open(&path).await.unwrap()
    }

    #[tokio::test]
    async fn snapshots_are_deduplicated_and_keep_binary_content() {
        let store = store().await;
        let first = store.insert(new_item("figure")).await.unwrap();
        let second = store.insert(new_item("figure")).await.unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(store.list().await.unwrap().len(), 1);
        assert_eq!(
            store.get(&first.id).await.unwrap().unwrap().content,
            Some(vec![1, 2, 3, 4])
        );
    }

    #[tokio::test]
    async fn text_excerpts_are_stored_and_deduplicated_per_session() {
        let store = store().await;
        let excerpt = NewLibraryItem {
            kind: "text".into(),
            title: "The p-value is significant".into(),
            language: None,
            code: "The p-value is significant across all replicates.".into(),
            content_type: None,
            content: None,
            source_path: None,
            ..new_item("code")
        };
        let first = store.insert(excerpt.clone()).await.unwrap();
        let second = store.insert(excerpt.clone()).await.unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.kind, "text");
        // The same excerpt starred as code is a distinct snapshot.
        let as_code = store
            .insert(NewLibraryItem {
                kind: "code".into(),
                ..excerpt
            })
            .await
            .unwrap();
        assert_ne!(first.id, as_code.id);
    }

    #[tokio::test]
    async fn list_rows_are_bounded_but_session_and_search_keep_full_semantics() {
        let store = store().await;
        let marker = "only-at-the-end";
        let code = format!("{}{}", "x".repeat(2_000), marker);
        let item = store
            .insert(NewLibraryItem {
                title: "large cell".into(),
                code: code.clone(),
                ..new_item("code")
            })
            .await
            .unwrap();

        let summaries = store.list_summaries().await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].code_preview.len() <= 512);
        assert!(!summaries[0].code_preview.contains(marker));

        let matches = store.search_summaries(marker, Some("code")).await.unwrap();
        assert_eq!(matches[0].id, item.id);
        assert_eq!(
            store.list_for_session("session-1").await.unwrap()[0].code,
            code
        );
    }

    #[tokio::test]
    async fn legacy_databases_are_rebuilt_to_accept_text_items() {
        let path = std::env::temp_dir()
            .join(format!(
                "wisp-library-migrate-test-{}",
                uuid::Uuid::new_v4()
            ))
            .join("library.sqlite");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query(
            "CREATE TABLE library_items (\
             id TEXT PRIMARY KEY, \
             kind TEXT NOT NULL CHECK(kind IN ('code','figure')), \
             title TEXT NOT NULL, language TEXT, code TEXT NOT NULL DEFAULT '', \
             content_type TEXT, content_blob BLOB, content_sha256 TEXT NOT NULL, \
             source_project_id TEXT NOT NULL, source_project_name TEXT NOT NULL, \
             source_session_id TEXT NOT NULL, source_session_title TEXT NOT NULL, \
             source_path TEXT, source_key TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL, \
             CHECK((kind='code' AND content_blob IS NULL) OR \
                   (kind='figure' AND content_blob IS NOT NULL)))",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO library_items(id,kind,title,code,content_sha256,\
             source_project_id,source_project_name,source_session_id,source_session_title,\
             source_key,created_at) VALUES('legacy-1','code','print(1)','print(1)','hash',\
             'project-1','Project one','session-1','Analysis',?,0)",
        )
        .bind("code\0k")
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;

        let store = LibraryStore::open(&path).await.unwrap();
        let excerpt = NewLibraryItem {
            kind: "text".into(),
            title: "excerpt".into(),
            language: None,
            content_type: None,
            content: None,
            source_path: None,
            ..new_item("code")
        };
        store.insert(excerpt).await.unwrap();
        let items = store.list().await.unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().any(|item| item.id == "legacy-1"));
        assert!(items.iter().any(|item| item.kind == "text"));
    }

    #[tokio::test]
    async fn items_are_carried_to_another_library_as_they_are_once() {
        let from = store().await;
        let code = from.insert(new_item("code")).await.unwrap();
        from.insert_version(&code.id, None, "print(2)".into())
            .await
            .unwrap();
        let figure = from.insert(new_item("figure")).await.unwrap();
        // Only a library that is there is read.
        let missing = std::env::temp_dir()
            .join(format!("wisp-library-carry-test-{}", uuid::Uuid::new_v4()))
            .join("library.sqlite");
        assert!(LibraryStore::read_records(&missing).await.is_err());

        let records = LibraryStore::records_in(&from.pool).await.unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].edits.len(), 1);
        let to = store().await;
        assert!(to.is_empty().await.unwrap());
        let mut unfit = records[1].clone();
        unfit.id = "unfit".into();
        unfit.source_key = "unfit".into();
        unfit.content = None;
        let mut carried = records.clone();
        carried.push(unfit);
        assert_eq!(
            to.adopt(&carried).await.unwrap(),
            [code.id.clone(), figure.id.clone()]
        );
        assert!(!to.is_empty().await.unwrap());
        let versions = to.list_versions(&code.id).await.unwrap();
        assert_eq!(
            versions.iter().map(|v| v.code.as_str()).collect::<Vec<_>>(),
            ["print(1)", "print(2)"]
        );
        assert_eq!(
            to.get(&figure.id).await.unwrap().unwrap().content,
            Some(vec![1, 2, 3, 4])
        );
        // A second time adds nothing.
        assert!(to.adopt(&records).await.unwrap().is_empty());
        assert_eq!(to.list().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn editing_appends_versions_and_never_touches_the_original() {
        let store = store().await;
        let item = store.insert(new_item("code")).await.unwrap();
        let v2 = store
            .insert_version(&item.id, Some("python".into()), "print(2)".into())
            .await
            .unwrap();
        let v3 = store
            .insert_version(&item.id, Some("python".into()), "print(3)".into())
            .await
            .unwrap();
        assert_eq!((v2.version_number, v3.version_number), (2, 3));
        assert_eq!(v2.parent_version_id.as_deref(), Some(item.id.as_str()));
        assert_eq!(v3.parent_version_id.as_deref(), Some(v2.id.as_str()));

        // The starred snapshot is byte-identical after edits.
        let stored = store.get(&item.id).await.unwrap().unwrap().item;
        assert_eq!(stored.code, "print(1)");

        let versions = store.list_versions(&item.id).await.unwrap();
        assert_eq!(
            versions
                .iter()
                .map(|v| (v.version_number, v.code.as_str(), v.origin.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "print(1)", "original"),
                (2, "print(2)", "edit"),
                (3, "print(3)", "edit"),
            ]
        );
        assert_eq!(versions[0].id, item.id);

        // Saving the current code again is a no-op, not a new version.
        let again = store
            .insert_version(&item.id, Some("python".into()), "print(3)".into())
            .await
            .unwrap();
        assert_eq!(again.id, v3.id);
        assert_eq!(store.list_versions(&item.id).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn an_edit_is_checked_and_keeps_the_items_language() {
        let store = store().await;
        let item = store.insert(new_item("code")).await.unwrap();
        let edited = store
            .edit_code(&item.id, Some("  ".into()), "print(2)".into())
            .await
            .unwrap();
        assert_eq!(edited.version_number, 2);
        assert_eq!(edited.language.as_deref(), Some("python"));
        let renamed = store
            .edit_code(&item.id, Some(" r ".into()), "print(3)".into())
            .await
            .unwrap();
        assert_eq!(renamed.language.as_deref(), Some("r"));
        for (id, code, why) in [
            (item.id.as_str(), " \n".to_owned(), "Code is empty"),
            (
                item.id.as_str(),
                "x".repeat(CODE_LIMIT + 1),
                "Code is too large to add to the library",
            ),
            ("missing", "print(4)".to_owned(), "Library item not found"),
        ] {
            let error = store.edit_code(id, None, code).await.unwrap_err();
            assert_eq!(error.to_string(), why);
        }
        let excerpt = store
            .insert(NewLibraryItem {
                kind: "text".into(),
                language: None,
                content_type: None,
                content: None,
                source_path: None,
                ..new_item("code")
            })
            .await
            .unwrap();
        assert_eq!(
            store
                .edit_code(&excerpt.id, None, "changed".into())
                .await
                .unwrap_err()
                .to_string(),
            "Text excerpts cannot be edited"
        );
        assert_eq!(store.list_versions(&item.id).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn deleting_an_item_removes_its_versions() {
        let store = store().await;
        let item = store.insert(new_item("code")).await.unwrap();
        store
            .insert_version(&item.id, None, "print(2)".into())
            .await
            .unwrap();
        assert!(store.delete(&item.id).await.unwrap());
        assert!(store.list_versions(&item.id).await.unwrap().is_empty());
        let orphans: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM library_item_versions WHERE item_id=?")
                .bind(&item.id)
                .fetch_one(&store.pool)
                .await
                .unwrap();
        assert_eq!(orphans, 0);
    }

    #[tokio::test]
    async fn deleting_a_star_does_not_touch_other_snapshots() {
        let store = store().await;
        let figure = store.insert(new_item("figure")).await.unwrap();
        let code = store.insert(new_item("code")).await.unwrap();
        assert!(store.delete(&figure.id).await.unwrap());
        assert!(store.get(&figure.id).await.unwrap().is_none());
        assert_eq!(store.get(&code.id).await.unwrap().unwrap().item, code);
    }

    #[tokio::test]
    async fn project_deletion_cannot_cascade_into_the_global_library() {
        let dir = std::env::temp_dir().join(format!(
            "wisp-library-separate-db-test-{}",
            uuid::Uuid::new_v4()
        ));
        let project_store = Store::open(&dir.join("wisp.sqlite")).await.unwrap();
        let library = LibraryStore::open(&dir.join("library.sqlite"))
            .await
            .unwrap();
        let project_root = dir.join("project-one").to_string_lossy().into_owned();
        project_store
            .create_project("project-1", "Project one", &project_root)
            .await
            .unwrap();
        project_store
            .create_frame("session-1", "project-1", "OPERON", "model")
            .await
            .unwrap();
        project_store
            .append_message("session-1", 1, &Message::user("make a plot"))
            .await
            .unwrap();
        let starred = library.insert(new_item("figure")).await.unwrap();

        project_store.delete_project("project-1").await.unwrap();

        assert!(project_store
            .get_project("project-1")
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            library.get(&starred.id).await.unwrap().unwrap().content,
            Some(vec![1, 2, 3, 4])
        );
    }
}
