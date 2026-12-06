use super::*;
use crate::upgrade_backup::stamp_of;
use crate::{LibraryStore, Store, KNOWN_MIGRATIONS, PROJECT_DATABASE};
use sqlx::SqlitePool;
use std::collections::BTreeMap;

const FUTURE: &str = "9999_from_a_newer_wisp";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

async fn raw(path: &Path) -> SqlitePool {
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap()
}

/// Records `names` as applied and sets `user_version`, as a newer build
/// would, then releases the file so its WAL is checkpointed away.
async fn plant(path: &Path, names: &[&str], stamp: Option<i64>) {
    let pool = raw(path).await;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS wisp_schema_migrations (\
         version TEXT PRIMARY KEY, applied_at INTEGER NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    for name in names {
        sqlx::query("INSERT OR IGNORE INTO wisp_schema_migrations(version,applied_at) VALUES(?,1)")
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    if let Some(stamp) = stamp {
        sqlx::query(&format!("PRAGMA user_version={stamp}"))
            .execute(&pool)
            .await
            .unwrap();
    }
    Store::close_pool(&pool).await;
}

async fn user_version(path: &Path) -> i64 {
    let pool = raw(path).await;
    let stamp = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    Store::close_pool(&pool).await;
    stamp
}

/// Releases the application database and every project database it opened.
async fn close(store: Store) {
    if let Some(registry) = &store.registry {
        for pool in registry.pools.lock().await.values() {
            Store::close_pool(pool).await;
        }
    }
    Store::close_pool(&store.pool).await;
}

/// Every file under `directory` and its bytes.
fn files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![directory.to_owned()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    found
}

#[test]
fn every_known_migration_is_listed_once() {
    let mut names = KNOWN_MIGRATIONS.to_vec();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), KNOWN_MIGRATIONS.len());
}

#[tokio::test]
async fn a_fresh_database_records_only_known_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("wisp.sqlite")).await.unwrap();
    let applied = store.schema_migrations().await.unwrap();
    assert!(!applied.is_empty());
    for name in applied {
        assert!(
            KNOWN_MIGRATIONS.contains(&name.as_str()),
            "{name} is not in KNOWN_MIGRATIONS"
        );
    }
}

#[tokio::test]
async fn an_unknown_migration_refuses_the_application_database_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let path = data.join("wisp.sqlite");
    close(Store::open(&path).await.unwrap()).await;
    plant(&path, &[FUTURE], Some(stamp_of("99.1.0"))).await;
    let before = files(&data);

    let error = Store::open(&path).await.err().expect("refused");
    let newer = newer_schema_error(&error).expect("typed refusal");
    assert_eq!(newer.kind, DatabaseKind::Application);
    assert_eq!(newer.path, path);
    assert_eq!(newer.newer_version.as_deref(), Some("99.1.0"));
    assert_eq!(newer.unknown_migrations, [FUTURE]);
    assert!(error.to_string().contains("newer version of Wisp"));
    assert!(error.to_string().contains("Update Wisp"));
    for refused in [
        Store::open_application(&path).await.err(),
        Store::open_existing_for_commands(&path).await.err(),
        Store::open_snapshot(&path).await.err(),
    ] {
        assert!(newer_schema_error(&refused.expect("refused")).is_some());
    }

    // No migration, no user_version change, no backup, no sidecar files.
    assert_eq!(files(&data), before);
    assert!(!data.join("backups").exists());
    assert_eq!(user_version(&path).await, stamp_of("99.1.0"));
}

#[tokio::test]
async fn a_live_wal_is_read_before_deciding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wisp.sqlite");
    close(Store::open(&path).await.unwrap()).await;
    // A writer that is still open keeps its commit in the WAL.
    let writer = raw(&path).await;
    sqlx::query("INSERT INTO wisp_schema_migrations(version,applied_at) VALUES(?,1)")
        .bind(FUTURE)
        .execute(&writer)
        .await
        .unwrap();
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    assert!(Path::new(&wal).exists());
    let error = Store::open(&path).await.err().expect("refused");
    assert_eq!(
        newer_schema_error(&error).unwrap().unknown_migrations,
        [FUTURE]
    );
    Store::close_pool(&writer).await;
}

#[tokio::test]
async fn a_newer_version_with_only_known_migrations_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wisp.sqlite");
    close(Store::open(&path).await.unwrap()).await;
    plant(&path, &[], Some(stamp_of("99.0.0"))).await;

    let store = Store::open(&path).await.unwrap();
    close(store).await;
    assert_eq!(user_version(&path).await, stamp_of(CURRENT));
    // Today's behaviour: a copy is taken before this version touches it.
    assert!(std::fs::read_dir(dir.path().join("backups"))
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().contains(".pre-")));
}

#[tokio::test]
async fn an_older_database_is_migrated_forward() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wisp.sqlite");
    let store = Store::open(&path).await.unwrap();
    sqlx::query("DELETE FROM wisp_schema_migrations WHERE version=?")
        .bind(crate::PROJECT_DATABASE_RECOVERIES_MIGRATION)
        .execute(&store.pool)
        .await
        .unwrap();
    close(store).await;
    plant(&path, &[], Some(stamp_of("1.0.0"))).await;

    let store = Store::open(&path).await.unwrap();
    assert!(store
        .schema_migrations()
        .await
        .unwrap()
        .iter()
        .any(|name| name == crate::PROJECT_DATABASE_RECOVERIES_MIGRATION));
    close(store).await;
    assert_eq!(user_version(&path).await, stamp_of(CURRENT));
}

#[tokio::test]
async fn a_database_without_a_migrations_table_passes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("untracked.sqlite");
    let pool = raw(&path).await;
    sqlx::query("CREATE TABLE notes(body TEXT)")
        .execute(&pool)
        .await
        .unwrap();
    Store::close_pool(&pool).await;
    refuse_newer_schema(&path, DatabaseKind::Application, KNOWN_MIGRATIONS)
        .await
        .unwrap();
    // Missing and empty files have nothing to check either.
    let missing = dir.path().join("missing.sqlite");
    refuse_newer_schema(&missing, DatabaseKind::Project, KNOWN_MIGRATIONS)
        .await
        .unwrap();
    assert!(!missing.exists());
    let empty = dir.path().join("empty.sqlite");
    std::fs::write(&empty, b"").unwrap();
    refuse_newer_schema(&empty, DatabaseKind::Library, &[])
        .await
        .unwrap();
    // A pre-tracking database opens and is migrated as before.
    close(Store::open(&path).await.unwrap()).await;
}

#[tokio::test]
async fn an_interrupted_migration_marker_keeps_its_handling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wisp.sqlite");
    close(Store::open(&path).await.unwrap()).await;
    // This version's own interrupted migration is finished on the next open.
    plant(&path, &[], Some(-stamp_of(CURRENT))).await;
    close(Store::open(&path).await.unwrap()).await;
    assert_eq!(user_version(&path).await, stamp_of(CURRENT));

    // A newer version interrupted after recording a migration of its own.
    plant(&path, &[FUTURE], Some(-stamp_of("99.2.0"))).await;
    let error = Store::open(&path).await.err().expect("refused");
    let newer = newer_schema_error(&error).unwrap();
    assert_eq!(newer.newer_version.as_deref(), Some("99.2.0"));
    assert_eq!(user_version(&path).await, -stamp_of("99.2.0"));
}

#[tokio::test]
async fn an_unreadable_migrations_table_is_an_error_not_a_pass() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wisp.sqlite");
    let pool = raw(&path).await;
    sqlx::query("CREATE TABLE wisp_schema_migrations(name TEXT)")
        .execute(&pool)
        .await
        .unwrap();
    Store::close_pool(&pool).await;
    let error = refuse_newer_schema(&path, DatabaseKind::Application, KNOWN_MIGRATIONS)
        .await
        .err()
        .expect("a read error");
    assert!(newer_schema_error(&error).is_none());
    assert!(Store::open(&path).await.is_err());
}

#[tokio::test]
async fn the_library_database_is_refused_once_a_newer_build_records_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.sqlite");
    plant(&path, &[FUTURE], Some(stamp_of("99.0.0"))).await;
    let before = files(dir.path());

    let error = LibraryStore::open(&path).await.err().expect("refused");
    let newer = newer_schema_error(&error).unwrap();
    assert_eq!(newer.kind, DatabaseKind::Library);
    assert_eq!(newer.path, path);
    assert_eq!(newer.unknown_migrations, [FUTURE]);
    assert_eq!(files(dir.path()), before);

    // A library this build wrote has no migration names and opens.
    LibraryStore::open(&dir.path().join("ours.sqlite"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_refused_project_database_leaves_other_projects_open() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("data").join("wisp.sqlite");
    let newer = dir.path().join("newer");
    let other = dir.path().join("other");
    let store = Store::open_application(&global).await.unwrap();
    store
        .set_setting("decentralized_project_storage", "true")
        .await
        .unwrap();
    store
        .create_project("newer", "Newer", newer.to_str().unwrap())
        .await
        .unwrap();
    store
        .create_project("other", "Other", other.to_str().unwrap())
        .await
        .unwrap();
    close(store).await;
    let database = newer.join(PROJECT_DATABASE);
    plant(&database, &[FUTURE], Some(stamp_of("99.0.0"))).await;
    let before = files(&newer);

    let store = Store::open_application(&global).await.unwrap();
    let error = store.list_sessions("newer").await.err().expect("refused");
    let refused = newer_schema_error(&error).unwrap();
    assert_eq!(refused.kind, DatabaseKind::Project);
    assert_eq!(
        dunce::canonicalize(&refused.path).unwrap(),
        dunce::canonicalize(&database).unwrap()
    );
    assert_eq!(refused.newer_version.as_deref(), Some("99.0.0"));
    // Other projects and listings that skip unavailable projects still work.
    store.list_sessions("other").await.unwrap();
    store.list_active_runs().await.unwrap();
    assert!(store
        .list_projects()
        .await
        .unwrap()
        .iter()
        .any(|row| row.0 == "newer"));
    close(store).await;
    // Not recovered as damaged, not migrated, not backed up.
    assert_eq!(files(&newer), before);
    let copies = std::fs::read_dir(dir.path().join("data").join("backups"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned());
    assert!(copies.into_iter().all(|name| !name.starts_with("project-")));

    // Importing the folder into another install is refused the same way.
    let elsewhere = Store::open_application(&dir.path().join("elsewhere").join("wisp.sqlite"))
        .await
        .unwrap();
    let error = elsewhere
        .register_project_folder(&newer)
        .await
        .err()
        .expect("refused");
    assert_eq!(
        newer_schema_error(&error).unwrap().kind,
        DatabaseKind::Project
    );
    assert!(elsewhere.get_project("newer").await.unwrap().is_none());
    close(elsewhere).await;
    assert_eq!(files(&newer), before);
}
