//! Refuse a database that a newer schema wrote, before anything touches it.
//!
//! Each migration this crate applies records its name in
//! `wisp_schema_migrations`. A database that has applied a migration this
//! build does not know was written by a newer schema: migrating it, backing
//! it up on its behalf or writing to it would mix two schemas, so opening it
//! fails with [`NewerSchemaError`] instead. The version in `PRAGMA
//! user_version` is only reported, never the gate: a newer build that added
//! no migration leaves a database this build still opens, so stepping back
//! one patch release keeps working.
//!
//! The check reads through its own read-only connection. With no WAL or
//! journal file beside the database the connection is also `immutable`, so a
//! refused database gets no `-wal` or `-shm` sidecar either; when a WAL file
//! already exists its contents are part of the database and must be read.
//! A read that fails is an error, never a pass; SQLite's own error stays in
//! the chain, so a damaged project database is still recognised as damaged
//! and restored (`Store::route_project`).
use anyhow::{Context, Result};
use sqlx::{ConnectOptions, Connection};
use std::path::{Path, PathBuf};

/// Which of Wisp's databases was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseKind {
    /// `wisp.sqlite` in the data directory.
    Application,
    /// `library.sqlite` in the data directory.
    Library,
    /// `.wisp/project.sqlite` in a project folder, or a synced or exported
    /// copy of one.
    Project,
}

impl DatabaseKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::Library => "library",
            Self::Project => "project",
        }
    }
}

/// A database has applied migrations this build does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewerSchemaError {
    pub kind: DatabaseKind,
    pub path: PathBuf,
    /// The version recorded in `PRAGMA user_version`, when it is readable and
    /// newer than this build (`2.1.0`).
    pub newer_version: Option<String>,
    /// Applied migration names this build does not know, in sorted order.
    pub unknown_migrations: Vec<String>,
}

impl std::fmt::Display for NewerSchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The {} database at {} was last opened by a newer version of Wisp",
            self.kind.label(),
            self.path.display()
        )?;
        if let Some(version) = &self.newer_version {
            write!(f, " ({version})")?;
        }
        write!(
            f,
            ", which changed it in ways this version ({}) does not understand. Update Wisp to \
             open it; it was left unchanged. Unknown schema changes: {}",
            env!("CARGO_PKG_VERSION"),
            self.unknown_migrations.join(", ")
        )
    }
}

impl std::error::Error for NewerSchemaError {}

/// The refusal anywhere in `error`'s chain, also under added context.
pub fn newer_schema_error(error: &anyhow::Error) -> Option<&NewerSchemaError> {
    error.chain().find_map(|cause| cause.downcast_ref())
}

/// Fails with [`NewerSchemaError`] when the database at `path` has applied a
/// migration not in `known`. A missing or empty file and a database with no
/// `wisp_schema_migrations` table (new, or from before names were recorded)
/// pass. A table that cannot be read is an error, never a pass.
pub(crate) async fn refuse_newer_schema(
    path: &Path,
    kind: DatabaseKind,
    known: &[&str],
) -> Result<()> {
    if path == Path::new(":memory:") {
        return Ok(());
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() > 0 => {}
        // Nothing written yet, or not a file: opening reports that itself.
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Inspect the database schema: {}", path.display()));
        }
    }
    let beside = |suffix: &str| {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        Path::new(&sidecar).exists()
    };
    let (wal, journal) = (beside("-wal"), beside("-journal"));
    let found = if !wal && !journal {
        // The file alone is the database: read it as an immutable file, which
        // takes no lock and leaves no sidecar. A writer that started meanwhile
        // can make that read fail; the locked read below then decides.
        match read(path, known, true, true).await {
            Ok(found) => Ok(found),
            Err(_) => read(path, known, false, true).await,
        }
    } else {
        // A WAL is read in place. A rollback journal left by a crash must be
        // rolled back before the file can be read, which SQLite does on any
        // writable connection; that restores the last committed state and
        // nothing more.
        read(path, known, false, !journal).await
    };
    let (unknown, stamp) =
        found.with_context(|| format!("Read the applied migrations of {}", path.display()))?;
    if unknown.is_empty() {
        return Ok(());
    }
    let current = super::upgrade_backup::stamp_of(env!("CARGO_PKG_VERSION"));
    let error = NewerSchemaError {
        kind,
        path: path.to_owned(),
        newer_version: stamp
            .map(i64::abs)
            .filter(|stamp| *stamp > current)
            .map(super::upgrade_backup::version_of),
        unknown_migrations: unknown,
    };
    tracing::warn!(%error, "Refused a database written by a newer schema");
    Err(error.into())
}

/// One connection's answer; it is closed before returning, so the caller can
/// open, move or remove the file next (Windows keeps open files in place).
async fn read(
    path: &Path,
    known: &[&str],
    immutable: bool,
    read_only: bool,
) -> Result<(Vec<String>, Option<i64>)> {
    let mut connection = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(read_only)
        .immutable(immutable)
        .create_if_missing(false)
        .busy_timeout(std::time::Duration::from_secs(5))
        .connect()
        .await?;
    let found = unknown_migrations(&mut connection, known).await;
    let _ = connection.close().await;
    found
}

/// The unknown applied names, sorted, and `user_version` when readable.
async fn unknown_migrations(
    connection: &mut sqlx::SqliteConnection,
    known: &[&str],
) -> Result<(Vec<String>, Option<i64>)> {
    let tracked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='wisp_schema_migrations')",
    )
    .fetch_one(&mut *connection)
    .await?;
    if !tracked {
        return Ok((Vec::new(), None));
    }
    let applied: Vec<String> = sqlx::query_scalar("SELECT version FROM wisp_schema_migrations")
        .fetch_all(&mut *connection)
        .await?;
    let mut unknown: Vec<String> = applied
        .into_iter()
        .filter(|name| !known.contains(&name.as_str()))
        .collect();
    if unknown.is_empty() {
        return Ok((unknown, None));
    }
    unknown.sort_unstable();
    unknown.dedup();
    let stamp = sqlx::query_scalar::<_, i64>("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await
        .ok();
    Ok((unknown, stamp))
}

#[cfg(test)]
#[path = "schema_guard_tests.rs"]
mod tests;
