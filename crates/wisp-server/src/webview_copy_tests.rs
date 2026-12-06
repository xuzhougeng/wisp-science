//! Bringing 1.x (WebView desktop) projects over by copying them into new
//! folders, over fixture WebView profiles in temporary directories: the
//! destination checks, the space check with an injected probe, cancelling
//! and failing part-way, a repeated import, and that the 1.x data is
//! byte-for-byte what it was, with no SQLite companion files beside it.
use super::*;
use crate::webview_copy::{
    check_destination, plan, relation, BeforeFile, Candidate, CopyHooks, Relation, SPACE_RESERVE,
};
use desktop::{WebViewChoice, WebViewRefusal};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A fixture WebView installation: its data folder with its database,
/// a project kept in that database (`kept`, two files and a subfolder),
/// one that keeps its own database in its folder (`own`), and an
/// unrelated project folder (`other`).
struct Fixture {
    temp: tempfile::TempDir,
    database: PathBuf,
    kept: PathBuf,
    own: PathBuf,
    other: PathBuf,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let webview = temp.path().join("webview-data");
        let database = webview.join("wisp.sqlite");
        let kept = temp.path().join("research").join("kept");
        let own = temp.path().join("research").join("own");
        let other = temp.path().join("research").join("other");
        for folder in [&kept, &own, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::create_dir_all(kept.join("data")).unwrap();
        std::fs::write(kept.join("counts.csv"), "gene,count\nA,1\n").unwrap();
        std::fs::write(kept.join("data").join("reads.txt"), "ACGT".repeat(64)).unwrap();
        std::fs::write(own.join("notes.md"), "# Own study\n").unwrap();
        {
            let store = wisp_store::Store::open_application(&database)
                .await
                .unwrap();
            store
                .create_project("kept", "Kept study", kept.to_str().unwrap())
                .await
                .unwrap();
            store
                .create_frame("kept-1", "kept", "agent", "model")
                .await
                .unwrap();
            store
                .append_message("kept-1", 1, &Message::user("saved conversation"))
                .await
                .unwrap();
            store
                .create_project("own", "Own study", own.to_str().unwrap())
                .await
                .unwrap();
            store
                .create_frame("own-1", "own", "agent", "model")
                .await
                .unwrap();
            store
                .append_message("own-1", 1, &Message::user("kept in its folder"))
                .await
                .unwrap();
            store.migrate_project_storage("own").await.unwrap();
            store
                .create_project("other", "Other study", other.to_str().unwrap())
                .await
                .unwrap();
            store.set_setting("memory_enabled", "false").await.unwrap();
        }
        settle(&database).await;
        settle(&own.join(".wisp/project.sqlite")).await;
        Self {
            temp,
            database,
            kept,
            own,
            other,
        }
    }

    async fn server(&self) -> Server {
        Server::open_with_models(config(self.temp.path()), models(Arc::default(), false))
            .await
            .unwrap()
    }

    fn copies(&self) -> PathBuf {
        self.temp.path().join("copies")
    }

    fn choice(&self, id: &str) -> WebViewChoice {
        WebViewChoice {
            id: id.into(),
            destination: self.copies().join(id),
        }
    }

    /// Everything of the 1.x installation, listed with sizes and hashes.
    fn listing(&self) -> BTreeMap<String, String> {
        let mut listing = BTreeMap::new();
        for root in [
            self.database.parent().unwrap(),
            self.kept.as_path(),
            self.own.as_path(),
            self.other.as_path(),
        ] {
            listing.extend(list(root));
        }
        listing
    }
}

/// Folds a fixture database's log into it until no companion file is left,
/// as connections of the dropped store close in the background.
async fn settle(database: &Path) {
    for _ in 0..50 {
        settle_webview_database(database).await;
        let beside = |suffix: &str| {
            let mut name = database.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name).exists()
        };
        if !beside("-wal") && !beside("-shm") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("{} kept its companion files", database.display());
}

/// Every entry under `root`: a file with its size and SHA-256, a folder,
/// or a link with its target.
fn list(root: &Path) -> BTreeMap<String, String> {
    let mut listing = BTreeMap::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry.unwrap();
        let key = entry.path().to_string_lossy().into_owned();
        let kind = entry.file_type();
        let value = if kind.is_file() {
            let bytes = std::fs::read(entry.path()).unwrap();
            format!("{} {}", bytes.len(), hex::encode(Sha256::digest(&bytes)))
        } else if kind.is_symlink() {
            format!(
                "link {}",
                std::fs::read_link(entry.path()).unwrap().display()
            )
        } else {
            "folder".into()
        };
        listing.insert(key, value);
    }
    listing
}

/// No SQLite companion file anywhere in a listing.
fn assert_no_sidecars(listing: &BTreeMap<String, String>) {
    for path in listing.keys() {
        assert!(
            !["-wal", "-shm", "-journal"]
                .iter()
                .any(|suffix| path.ends_with(suffix)),
            "{path}"
        );
    }
}

fn hooks(free: Option<u64>, before_file: Option<Arc<BeforeFile>>) -> CopyHooks {
    CopyHooks {
        probe: Arc::new(move |_: &Path| free),
        before_file,
    }
}

fn plenty() -> CopyHooks {
    hooks(Some(u64::MAX), None)
}

#[tokio::test]
async fn both_kinds_of_project_are_copied_to_new_folders_and_the_1x_data_is_untouched() {
    let fixture = Fixture::new().await;
    let before = fixture.listing();
    assert_no_sidecars(&before);
    let server = fixture.server().await;

    let data = server.webview_data(&fixture.database).await.unwrap();
    assert_eq!(
        fixture.listing(),
        before,
        "listing wrote beside the 1.x data"
    );
    let choices = [fixture.choice("kept"), fixture.choice("own")];
    let planned = server
        .plan_webview_import_with(&fixture.database, &data.projects, &choices, &plenty())
        .await
        .unwrap();
    assert!(planned.projects.iter().all(|row| row.refused.is_none()));
    assert_eq!(planned.projects[0].files, 2);
    assert_eq!(planned.projects[0].bytes, 15 + 256);
    assert_eq!(planned.volumes.len(), 1);
    assert_eq!(
        planned.volumes[0].needed,
        planned.projects.iter().map(|row| row.bytes).sum::<u64>()
    );

    let outcome = server
        .import_webview_with(
            &fixture.database,
            &choices,
            &["memory".into()],
            &[],
            &plenty(),
        )
        .await
        .unwrap();
    assert!(!outcome.cancelled);
    for done in &outcome.projects {
        assert!(done.error.is_none(), "{done:?}");
    }
    assert_eq!(outcome.settings, ["memory"]);

    // The project kept in the WebView's database: its records here, its
    // files in the new folder.
    let kept = dunce::canonicalize(fixture.copies().join("kept")).unwrap();
    let (_, _, root) = server
        .0
        .store
        .get_project_meta("kept")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(PathBuf::from(root), kept);
    assert_eq!(server.0.store.list_sessions("kept").await.unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(kept.join("data/reads.txt")).unwrap(),
        "ACGT".repeat(64)
    );
    // The one with its own database brings it along, registered at the
    // new folder.
    let own = dunce::canonicalize(fixture.copies().join("own")).unwrap();
    let (_, _, root) = server
        .0
        .store
        .get_project_meta("own")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(PathBuf::from(root), own);
    assert!(own.join(".wisp/project.sqlite").is_file());
    assert_eq!(server.0.store.list_sessions("own").await.unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(own.join("notes.md")).unwrap(),
        "# Own study\n"
    );
    // The copies of the WebView's databases are gone.
    assert!(!server.0.config.data.join("webview-import").exists());
    server.shutdown().await;

    // Every 1.x file is as it was, and nothing appeared beside them.
    let after = fixture.listing();
    assert_eq!(after, before);
    assert_no_sidecars(&after);
    // 1.x opens its projects where they were, conversations and all.
    let webview = wisp_store::Store::open_application(&fixture.database)
        .await
        .unwrap();
    assert_eq!(webview.list_sessions("kept").await.unwrap().len(), 1);
    assert_eq!(webview.list_sessions("own").await.unwrap().len(), 1);
    let (_, _, root) = webview.get_project_meta("own").await.unwrap().unwrap();
    assert_eq!(
        dunce::canonicalize(root).unwrap(),
        dunce::canonicalize(&fixture.own).unwrap()
    );
}

#[tokio::test]
async fn a_repeated_import_reports_the_project_as_here_and_copies_nothing() {
    let fixture = Fixture::new().await;
    let server = fixture.server().await;
    let first = server
        .import_webview_with(
            &fixture.database,
            &[fixture.choice("kept")],
            &[],
            &[],
            &plenty(),
        )
        .await
        .unwrap();
    assert!(first.projects[0].error.is_none());
    let data = server.webview_data(&fixture.database).await.unwrap();
    assert!(data.projects.iter().find(|p| p.id == "kept").unwrap().here);

    let elsewhere = WebViewChoice {
        id: "kept".into(),
        destination: fixture.temp.path().join("second"),
    };
    let again = server
        .import_webview_with(&fixture.database, &[elsewhere], &[], &[], &plenty())
        .await
        .unwrap();
    assert_eq!(again.projects[0].refused, Some(WebViewRefusal::AlreadyHere));
    assert!(!fixture.temp.path().join("second").exists());
    assert_eq!(
        server
            .0
            .store
            .list_projects()
            .await
            .unwrap()
            .iter()
            .filter(|row| row.0 == "kept")
            .count(),
        1
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_project_that_does_not_fit_is_refused_before_anything_is_copied() {
    let fixture = Fixture::new().await;
    let before = fixture.listing();
    let server = fixture.server().await;
    let data = server.webview_data(&fixture.database).await.unwrap();
    let choices = [fixture.choice("kept"), fixture.choice("own")];
    // Room for the reserve and the first project only.
    let room = SPACE_RESERVE + 15 + 256;
    let planned = server
        .plan_webview_import_with(
            &fixture.database,
            &data.projects,
            &choices,
            &hooks(Some(room), None),
        )
        .await
        .unwrap();
    assert_eq!(planned.projects[0].refused, None);
    assert!(matches!(
        planned.projects[1].refused,
        Some(WebViewRefusal::NoSpace { free, .. }) if free == room
    ));
    assert_eq!(planned.volumes[0].free, Some(room));

    let outcome = server
        .import_webview_with(&fixture.database, &choices, &[], &[], &hooks(Some(0), None))
        .await
        .unwrap();
    for done in &outcome.projects {
        assert!(
            matches!(done.refused, Some(WebViewRefusal::NoSpace { .. })),
            "{done:?}"
        );
    }
    assert!(!fixture.copies().exists());
    assert!(server.0.store.get_project("kept").await.unwrap().is_none());
    // Free space the system does not report is not a refusal.
    let unknown = server
        .plan_webview_import_with(
            &fixture.database,
            &data.projects,
            &choices,
            &hooks(None, None),
        )
        .await
        .unwrap();
    assert!(unknown.projects.iter().all(|row| row.refused.is_none()));
    server.shutdown().await;
    assert_eq!(fixture.listing(), before);
}

#[tokio::test]
async fn cancelling_part_way_removes_the_project_at_hand_and_keeps_the_finished_one() {
    let fixture = Fixture::new().await;
    let before = fixture.listing();
    let server = fixture.server().await;
    // `own` is copied first, then `kept` is cancelled after its first file.
    let (own_files, _) = crate::webview_copy::measure(&fixture.own).unwrap();
    let cancel = server.clone();
    let hook: Arc<BeforeFile> = Arc::new(move |copied| {
        if copied == own_files + 1 {
            cancel.cancel_webview_import();
        }
        Ok(())
    });
    let choices = [
        fixture.choice("own"),
        fixture.choice("kept"),
        fixture.choice("other"),
    ];
    let outcome = server
        .import_webview_with(
            &fixture.database,
            &choices,
            &["memory".into()],
            &[],
            &hooks(Some(u64::MAX), Some(hook)),
        )
        .await
        .unwrap();
    assert!(outcome.cancelled);
    assert!(
        outcome.projects[0].error.is_none(),
        "{:?}",
        outcome.projects[0]
    );
    assert_eq!(outcome.projects[1].refused, Some(WebViewRefusal::Cancelled));
    assert_eq!(outcome.projects[2].refused, Some(WebViewRefusal::Cancelled));
    // Nothing else came once cancelled.
    assert!(outcome.settings.is_empty());
    assert!(server
        .0
        .store
        .get_setting("memory_enabled")
        .await
        .unwrap()
        .is_none());
    assert!(server.0.store.get_project("own").await.unwrap().is_some());
    assert!(fixture.copies().join("own/notes.md").is_file());
    assert!(server.0.store.get_project("kept").await.unwrap().is_none());
    assert!(!fixture.copies().join("kept").exists());
    assert!(!fixture.copies().join("other").exists());
    // A later import starts afresh and brings what was left.
    let rest = server
        .import_webview_with(&fixture.database, &choices[1..2], &[], &[], &plenty())
        .await
        .unwrap();
    assert!(rest.projects[0].error.is_none(), "{:?}", rest.projects[0]);
    server.shutdown().await;
    assert_eq!(fixture.listing(), before);
}

#[tokio::test]
async fn a_copy_that_fails_part_way_leaves_nothing_and_the_rest_go_on() {
    let fixture = Fixture::new().await;
    let before = fixture.listing();
    let server = fixture.server().await;
    // The destination's parent does not exist yet: it is made, and removed
    // again with the failed copy.
    let kept = WebViewChoice {
        id: "kept".into(),
        destination: fixture.temp.path().join("made").join("kept"),
    };
    // An existing empty destination is emptied, not removed.
    let empty = fixture.temp.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let own = WebViewChoice {
        id: "own".into(),
        destination: empty.clone(),
    };
    let hook: Arc<BeforeFile> = Arc::new(|copied| match copied {
        1 => anyhow::bail!("made-up disk error"),
        _ => Ok(()),
    });
    let outcome = server
        .import_webview_with(
            &fixture.database,
            &[kept, own, fixture.choice("other")],
            &[],
            &[],
            &hooks(Some(u64::MAX), Some(hook)),
        )
        .await
        .unwrap();
    assert!(!outcome.cancelled);
    let error = outcome.projects[0].error.as_deref().unwrap();
    assert!(error.contains("made-up disk error"), "{error}");
    assert!(server.0.store.get_project("kept").await.unwrap().is_none());
    assert!(!fixture.temp.path().join("made").exists());
    // The second failed at once too (the count stays at 1), leaving its
    // empty folder empty; the third, an empty folder, came.
    assert!(server.0.store.get_project("own").await.unwrap().is_none());
    assert!(empty.is_dir());
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
    assert!(
        outcome.projects[2].error.is_none(),
        "{:?}",
        outcome.projects[2]
    );
    assert!(server.0.store.get_project("other").await.unwrap().is_some());
    server.shutdown().await;
    assert_eq!(fixture.listing(), before);
}

#[tokio::test]
async fn each_refused_destination_is_refused_through_the_import_too() {
    let fixture = Fixture::new().await;
    let before = fixture.listing();
    let server = fixture.server().await;
    let busy = fixture.temp.path().join("busy");
    std::fs::create_dir(&busy).unwrap();
    std::fs::write(busy.join("mine.txt"), "mine").unwrap();
    let cases = [
        (fixture.kept.clone(), WebViewRefusal::SameFolder),
        (fixture.kept.join("copy"), WebViewRefusal::InsideSource),
        (fixture.other.join("kept"), WebViewRefusal::InsideWebView),
        (
            fixture.database.parent().unwrap().join("kept"),
            WebViewRefusal::InsideWebView,
        ),
        (
            server.0.config.data.join("kept"),
            WebViewRefusal::InsideHostData,
        ),
        (busy.clone(), WebViewRefusal::NotEmpty),
        (busy.join("mine.txt"), WebViewRefusal::NotAFolder),
        (PathBuf::from("relative/kept"), WebViewRefusal::NotAbsolute),
    ];
    for (destination, refused) in cases {
        let outcome = server
            .import_webview_with(
                &fixture.database,
                &[WebViewChoice {
                    id: "kept".into(),
                    destination: destination.clone(),
                }],
                &[],
                &[],
                &plenty(),
            )
            .await
            .unwrap();
        assert_eq!(
            outcome.projects[0].refused,
            Some(refused),
            "{destination:?}"
        );
    }
    // Two projects of one import may not share a folder.
    let outcome = server
        .import_webview_with(
            &fixture.database,
            &[
                fixture.choice("kept"),
                WebViewChoice {
                    id: "own".into(),
                    destination: fixture.copies().join("kept").join("own"),
                },
            ],
            &[],
            &[],
            &plenty(),
        )
        .await
        .unwrap();
    assert!(outcome.projects[0].error.is_none());
    assert_eq!(
        outcome.projects[1].refused,
        Some(WebViewRefusal::SharedDestination)
    );
    assert!(server.0.store.get_project("own").await.unwrap().is_none());
    server.shutdown().await;
    assert_eq!(fixture.listing(), before);
}

#[test]
fn destinations_are_checked_by_canonical_path() {
    let temp = tempfile::tempdir().unwrap();
    // Destinations arrive resolved from the plan; so do the folders they
    // are compared with.
    let root = dunce::canonicalize(temp.path()).unwrap();
    let source = root.join("lab");
    std::fs::create_dir_all(source.join("sub")).unwrap();
    let host = root.join("host");
    let check = |destination: &Path| check_destination(&source, destination, &[], &host, &[], &[]);
    assert_eq!(check(&source), Err(WebViewRefusal::SameFolder));
    // `..` is not followed to find where a destination is.
    assert_eq!(
        check(&source.join("sub").join("..")),
        Err(WebViewRefusal::NotAbsolute)
    );
    assert_eq!(
        check(&source.join("sub")),
        Err(WebViewRefusal::InsideSource)
    );
    assert_eq!(
        check(&source.join("sub/new/deeper")),
        Err(WebViewRefusal::InsideSource)
    );
    assert_eq!(check(&root), Err(WebViewRefusal::ContainsSource));
    // The temporary folder by its own spelling (a link on macOS) too.
    assert_eq!(check(temp.path()), Err(WebViewRefusal::ContainsSource));
    assert_eq!(check(&root.join("copy")), Ok(()));
    // A folder holding only what systems leave there counts as empty.
    let litter = root.as_path().join("litter");
    std::fs::create_dir(&litter).unwrap();
    std::fs::write(litter.join(".DS_Store"), "").unwrap();
    std::fs::write(litter.join("Thumbs.db"), "").unwrap();
    assert_eq!(check(&litter), Ok(()));
    // A folder that holds a project, or is one here.
    let project = root.as_path().join("project");
    std::fs::create_dir_all(project.join(".wisp")).unwrap();
    assert_eq!(check(&project), Err(WebViewRefusal::HoldsProject));
    let registered = root.as_path().join("registered");
    std::fs::create_dir(&registered).unwrap();
    assert_eq!(
        check_destination(
            &source,
            &registered,
            &[],
            &host,
            std::slice::from_ref(&registered),
            &[]
        ),
        Err(WebViewRefusal::HoldsProject)
    );
    // Earlier destinations of the same import.
    let first = root.as_path().join("first");
    assert_eq!(
        check_destination(
            &source,
            &first.join("inner"),
            &[],
            &host,
            &[],
            std::slice::from_ref(&first)
        ),
        Err(WebViewRefusal::SharedDestination)
    );
    assert_eq!(
        check_destination(
            &source,
            root.as_path().join("x").as_path(),
            &[],
            &host,
            &[],
            &[first]
        ),
        Ok(())
    );
    // A source that is gone.
    assert_eq!(
        check_destination(&root.join("gone"), &root.join("y"), &[], &host, &[], &[]),
        Err(WebViewRefusal::FolderMissing)
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_the_source_is_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("lab");
    std::fs::create_dir_all(&source).unwrap();
    let link = temp.path().join("alias");
    std::os::unix::fs::symlink(&source, &link).unwrap();
    let host = temp.path().join("host");
    let check = |destination: &Path| check_destination(&source, destination, &[], &host, &[], &[]);
    assert_eq!(check(&link), Err(WebViewRefusal::SameFolder));
    assert_eq!(check(&link.join("new")), Err(WebViewRefusal::InsideSource));
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn spellings_that_differ_only_in_case_are_the_same_folder() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Lab");
    std::fs::create_dir_all(&source).unwrap();
    let host = temp.path().join("host");
    let upper = dunce::canonicalize(temp.path()).unwrap().join("LAB");
    assert_eq!(
        check_destination(&source, &upper, &[], &host, &[], &[]),
        Err(WebViewRefusal::SameFolder)
    );
    assert_eq!(
        check_destination(&source, &upper.join("new"), &[], &host, &[], &[]),
        Err(WebViewRefusal::InsideSource)
    );
}

#[cfg(windows)]
#[test]
fn drive_letters_and_unc_prefixes_compare_in_one_spelling() {
    assert_eq!(
        relation(Path::new(r"c:\Lab"), Path::new(r"\\?\C:\lab")),
        Relation::Same
    );
    assert_eq!(
        relation(
            Path::new(r"\\Server\Share\lab\new"),
            Path::new(r"\\?\UNC\server\share\Lab")
        ),
        Relation::Inside
    );
    assert_eq!(
        relation(Path::new(r"D:\lab"), Path::new(r"C:\lab")),
        Relation::Apart
    );
}

#[test]
fn relations_are_by_whole_components() {
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    let path = |rest: &str| Path::new(root).join(rest);
    assert_eq!(relation(&path("a/b"), &path("a/b")), Relation::Same);
    assert_eq!(relation(&path("a/b/c"), &path("a/b")), Relation::Inside);
    assert_eq!(relation(&path("a"), &path("a/b")), Relation::Contains);
    // `a/bc` is not inside `a/b`.
    assert_eq!(relation(&path("a/bc"), &path("a/b")), Relation::Apart);
}

#[test]
fn a_1x_folder_holding_this_apps_data_is_not_a_guard() {
    let temp = tempfile::tempdir().unwrap();
    // A 1.x project kept in what is, here, the home folder.
    let home = temp.path().join("home");
    let host = home.join("data");
    let source = temp.path().join("lab");
    std::fs::create_dir_all(&host).unwrap();
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.txt"), "a").unwrap();
    let candidate = |destination: PathBuf| Candidate {
        id: "lab".into(),
        source: source.clone(),
        destination,
        refused: None,
    };
    let planned = plan(
        vec![candidate(home.join("lab"))],
        std::slice::from_ref(&home),
        &host,
        &[],
        &|_: &Path| None,
    );
    assert_eq!(planned.projects[0].refused, None);
    // Another 1.x folder is a guard.
    let other = temp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let planned = plan(
        vec![candidate(other.join("lab"))],
        &[other],
        &host,
        &[],
        &|_: &Path| None,
    );
    assert_eq!(
        planned.projects[0].refused,
        Some(WebViewRefusal::InsideWebView)
    );
}

#[tokio::test]
async fn the_first_launch_offer_is_made_once_and_only_without_projects() {
    let fixture = Fixture::new().await;
    let server = fixture.server().await;
    assert!(server.webview_import_offer().await.unwrap());
    server.mark_webview_import_offered().await.unwrap();
    assert!(!server.webview_import_offer().await.unwrap());
    server.shutdown().await;
    drop(server);

    let other = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(other.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = other.path().join("mine");
    std::fs::create_dir(&folder).unwrap();
    server.register_local_project(&folder).await.unwrap();
    assert!(!server.webview_import_offer().await.unwrap());
    server.shutdown().await;
}
