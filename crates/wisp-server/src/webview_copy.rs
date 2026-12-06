//! Copying a 1.x (WebView desktop) project into a new folder the user
//! chose, so the 1.x installation is never written to and can still open
//! its projects afterwards.
//!
//! Every source is only read: its files are copied with the standard
//! library (which clones them where the file system can), and a SQLite
//! database is copied out, with its write-ahead log, before anything opens
//! it, so no `-wal`, `-shm` or journal file appears beside the original.
//! A destination is checked first: never the source, inside it or around
//! it, never inside another 1.x project or the 1.x data folder, never a
//! folder that already holds something, and it must fit on its volume.
//! A copy that is cancelled or fails removes what it made.
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context, Result};

use crate::project_archive::TransferReporter;

/// What is kept free on a volume beyond the copy itself, so an import never
/// fills a disk to the last byte.
pub const SPACE_RESERVE: u64 = 64 * 1024 * 1024;

/// Files a system leaves in a folder by itself; a destination holding only
/// these counts as empty.
const SYSTEM_LITTER: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

/// A project's own database inside its folder, copied out as one
/// consistent snapshot rather than file by file.
const PROJECT_DATABASE: &str = wisp_store::PROJECT_DATABASE;

/// One project of the 1.x installation to bring over, and the new folder
/// it goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewChoice {
    pub id: String,
    pub destination: PathBuf,
}

/// Why a project is not copied to the folder chosen for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewRefusal {
    /// A project with its id is already here.
    AlreadyHere,
    /// The 1.x installation has no such project.
    NoSuchProject,
    /// Its 1.x folder is not on this computer.
    FolderMissing,
    /// The destination is not a full path, or names `..`.
    NotAbsolute,
    /// The destination is the 1.x folder itself.
    SameFolder,
    /// The destination is inside the 1.x folder.
    InsideSource,
    /// The destination holds the 1.x folder.
    ContainsSource,
    /// The destination is inside, or holds, another 1.x project's folder or
    /// the 1.x application's data folder.
    InsideWebView,
    /// The destination is inside this application's own data folder.
    InsideHostData,
    /// Another project of this import goes to the same folder, inside it or
    /// around it.
    SharedDestination,
    /// The destination already holds a Wisp project.
    HoldsProject,
    /// The destination is a folder with files in it.
    NotEmpty,
    /// The destination is a file.
    NotAFolder,
    /// The copy does not fit: what the projects going to this volume need
    /// (with [`SPACE_RESERVE`]) and what is free there.
    NoSpace { needed: u64, free: u64 },
    /// The source or the destination could not be read: why.
    Unreadable(String),
    /// The import was cancelled before or while this project was copied;
    /// nothing of it was kept.
    Cancelled,
}

impl WebViewRefusal {
    /// The reason in English, for logs and hosts without their own words.
    pub fn message(&self) -> String {
        match self {
            Self::AlreadyHere => "It is already here".into(),
            Self::NoSuchProject => "The WebView has no such project".into(),
            Self::FolderMissing => "Its folder is not on this computer".into(),
            Self::NotAbsolute => "Choose a full folder path".into(),
            Self::SameFolder => "Choose a folder other than its 1.x folder".into(),
            Self::InsideSource => "Choose a folder outside its 1.x folder".into(),
            Self::ContainsSource => "Choose a folder that does not hold its 1.x folder".into(),
            Self::InsideWebView => {
                "Choose a folder away from the 1.x projects and the 1.x data folder".into()
            }
            Self::InsideHostData => {
                "Keep project files separate from the host data directory".into()
            }
            Self::SharedDestination => "Another project of this import goes there".into(),
            Self::HoldsProject => "That folder already holds a project".into(),
            Self::NotEmpty => "That folder is not empty".into(),
            Self::NotAFolder => "That is a file, not a folder".into(),
            Self::NoSpace { needed, free } => {
                format!("Not enough space: {needed} bytes needed, {free} free")
            }
            Self::Unreadable(why) => why.clone(),
            Self::Cancelled => "The import was cancelled; nothing of it was kept".into(),
        }
    }
}

/// One project as it would be copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewPlanned {
    pub id: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    /// Files and bytes to copy; zero when it is refused before measuring.
    pub files: u64,
    pub bytes: u64,
    /// Why it would not be copied; `None` when it would.
    pub refused: Option<WebViewRefusal>,
}

/// One volume the copies go to: the folder its free space was read at,
/// what the projects accepted for it need, and what is free there
/// (`None` when the system did not say).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewVolume {
    pub at: PathBuf,
    pub needed: u64,
    pub free: Option<u64>,
}

/// What an import would copy, where, and whether it fits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebViewPlan {
    pub projects: Vec<WebViewPlanned>,
    pub volumes: Vec<WebViewVolume>,
}

/// Reads the free space at a folder; injected in tests.
pub(crate) type SpaceProbe = dyn Fn(&Path) -> Option<u64> + Send + Sync;
/// Called before each file is copied with how many were copied so far in
/// this import; an error stops the copy as a failure. Tests only.
pub(crate) type BeforeFile = dyn Fn(u64) -> Result<()> + Send + Sync;

/// What an import is run with besides its choices: the free-space probe
/// and, in tests, a hook before each file.
#[derive(Clone)]
pub(crate) struct CopyHooks {
    pub probe: Arc<SpaceProbe>,
    pub before_file: Option<Arc<BeforeFile>>,
}

impl Default for CopyHooks {
    fn default() -> Self {
        Self {
            probe: Arc::new(available_space),
            before_file: None,
        }
    }
}

/// One project to check: its id, its 1.x folder and where it would go.
pub(crate) struct Candidate {
    pub id: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    /// Why it cannot come whatever the destination, when it cannot.
    pub refused: Option<WebViewRefusal>,
}

/// Checks each candidate's destination, measures what would be copied and
/// whether it fits. `guards` are the other folders no destination may touch
/// (every 1.x project's folder and the 1.x data folder); `host_data` is this
/// application's data folder; `registered` are the roots of projects here.
/// A destination is checked against the ones accepted before it, in order.
pub(crate) fn plan(
    candidates: Vec<Candidate>,
    guards: &[PathBuf],
    host_data: &Path,
    registered: &[PathBuf],
    probe: &SpaceProbe,
) -> WebViewPlan {
    let host_data = resolved(host_data).unwrap_or_else(|_| host_data.to_path_buf());
    // A 1.x folder that holds this application's own data folder (a project
    // kept in the home folder, say) is written to by this application
    // anyway; guarding it would refuse every destination on the disk.
    let guards: Vec<PathBuf> = guards
        .iter()
        .filter_map(|guard| dunce::canonicalize(guard).ok())
        .filter(|guard| relation(&host_data, guard) != Relation::Inside)
        .collect();
    let registered: Vec<PathBuf> = registered
        .iter()
        .filter_map(|root| dunce::canonicalize(root).ok())
        .collect();
    let mut accepted: Vec<PathBuf> = Vec::new();
    // Per volume: the folder probed, what is needed so far, what is free.
    let mut volumes: BTreeMap<String, WebViewVolume> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut planned = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let mut row = WebViewPlanned {
            id: candidate.id,
            source: candidate.source.clone(),
            destination: candidate.destination.clone(),
            files: 0,
            bytes: 0,
            refused: candidate.refused,
        };
        if row.refused.is_none() {
            row.refused = check_destination(
                &candidate.source,
                &candidate.destination,
                &guards,
                &host_data,
                &registered,
                &accepted,
            )
            .err();
        }
        if row.refused.is_none() {
            match measure(&candidate.source) {
                Ok((files, bytes)) => {
                    row.files = files;
                    row.bytes = bytes;
                }
                Err(error) => row.refused = Some(WebViewRefusal::Unreadable(format!("{error:#}"))),
            }
        }
        if row.refused.is_none() {
            let at = nearest_existing(&candidate.destination);
            let key = volume_key(&at);
            let volume = volumes.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                WebViewVolume {
                    free: probe(&at),
                    at,
                    needed: 0,
                }
            });
            let needed = volume.needed.saturating_add(row.bytes);
            match volume.free {
                Some(free) if needed.saturating_add(SPACE_RESERVE) > free => {
                    row.refused = Some(WebViewRefusal::NoSpace {
                        needed: needed.saturating_add(SPACE_RESERVE),
                        free,
                    });
                }
                _ => volume.needed = needed,
            }
        }
        if row.refused.is_none() {
            accepted.push(resolved(&candidate.destination).unwrap_or(candidate.destination));
        }
        planned.push(row);
    }
    WebViewPlan {
        projects: planned,
        volumes: order
            .into_iter()
            .filter_map(|key| volumes.remove(&key))
            .collect(),
    }
}

/// Why `destination` may not receive a copy of `source`, when it may not.
pub(crate) fn check_destination(
    source: &Path,
    destination: &Path,
    guards: &[PathBuf],
    host_data: &Path,
    registered: &[PathBuf],
    accepted: &[PathBuf],
) -> std::result::Result<(), WebViewRefusal> {
    if !destination.is_absolute()
        || destination
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(WebViewRefusal::NotAbsolute);
    }
    let source = dunce::canonicalize(source).map_err(|_| WebViewRefusal::FolderMissing)?;
    let target =
        resolved(destination).map_err(|error| WebViewRefusal::Unreadable(error.to_string()))?;
    match relation(&target, &source) {
        Relation::Same => return Err(WebViewRefusal::SameFolder),
        Relation::Inside => return Err(WebViewRefusal::InsideSource),
        Relation::Contains => return Err(WebViewRefusal::ContainsSource),
        Relation::Apart => {}
    }
    if guards
        .iter()
        .any(|guard| relation(&target, guard) != Relation::Apart)
    {
        return Err(WebViewRefusal::InsideWebView);
    }
    if relation(&target, host_data) != Relation::Apart {
        return Err(WebViewRefusal::InsideHostData);
    }
    if accepted
        .iter()
        .any(|other| relation(&target, other) != Relation::Apart)
    {
        return Err(WebViewRefusal::SharedDestination);
    }
    match std::fs::symlink_metadata(&target) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(WebViewRefusal::Unreadable(error.to_string())),
        Ok(metadata) if !metadata.is_dir() => Err(WebViewRefusal::NotAFolder),
        Ok(_) => {
            if target.join(".wisp").exists()
                || registered
                    .iter()
                    .any(|root| relation(&target, root) == Relation::Same)
            {
                return Err(WebViewRefusal::HoldsProject);
            }
            if holds_anything(&target).map_err(|e| WebViewRefusal::Unreadable(e.to_string()))? {
                return Err(WebViewRefusal::NotEmpty);
            }
            Ok(())
        }
    }
}

/// Whether a folder holds anything besides what systems leave by themselves.
fn holds_anything(folder: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if !SYSTEM_LITTER
            .iter()
            .any(|litter| litter.eq_ignore_ascii_case(&name))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How one path stands to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relation {
    Same,
    /// The first is inside the second.
    Inside,
    /// The first holds the second.
    Contains,
    Apart,
}

/// How `path` stands to `other`, both resolved. Spellings are compared by
/// component, ignoring case where the system's volumes usually do (macOS
/// and Windows) and treating `\\?\C:` as `C:` and `\\?\UNC\s\x` as
/// `\\s\x`; on Unix the files themselves are compared too, so a link or a
/// different normalization of a name cannot slip through.
pub(crate) fn relation(path: &Path, other: &Path) -> Relation {
    let (a, b) = (key(path), key(other));
    if a == b {
        return Relation::Same;
    }
    if a.len() > b.len() && a.starts_with(&b) {
        return Relation::Inside;
    }
    if b.len() > a.len() && b.starts_with(&a) {
        return Relation::Contains;
    }
    identity_relation(path, other)
}

/// Whether two paths name the same file, compared by device and inode.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_: &Path, _: &Path) -> bool {
    false
}

/// The relation found by walking up the existing folders of each path and
/// comparing the files, for spellings the key does not catch.
fn identity_relation(path: &Path, other: &Path) -> Relation {
    if !cfg!(unix) {
        return Relation::Apart;
    }
    if path.exists() && other.exists() && same_file(path, other) {
        return Relation::Same;
    }
    if other.exists() && path.ancestors().skip(1).any(|up| same_file(up, other)) {
        return Relation::Inside;
    }
    if path.exists() && other.ancestors().skip(1).any(|up| same_file(up, path)) {
        return Relation::Contains;
    }
    Relation::Apart
}

/// A path's components as compared: a Windows prefix in one spelling, and
/// folded case on systems whose volumes ignore it by default.
fn key(path: &Path) -> Vec<String> {
    let fold = cfg!(any(windows, target_os = "macos"));
    path.components()
        .filter(|part| !matches!(part, Component::CurDir))
        .map(|part| {
            let text = match part {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                        format!("disk:{}", char::from(drive))
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
                        "unc:{}\\{}",
                        server.to_string_lossy(),
                        share.to_string_lossy()
                    ),
                    _ => prefix.as_os_str().to_string_lossy().into_owned(),
                },
                Component::RootDir => "/".into(),
                other => other.as_os_str().to_string_lossy().into_owned(),
            };
            if fold {
                text.to_lowercase()
            } else {
                text
            }
        })
        .collect()
}

/// `path` with the part that exists resolved to its canonical form (links
/// followed, `\\?\` dropped where safe) and the rest appended as written.
pub(crate) fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    let mut rest = Vec::new();
    let mut existing = path;
    loop {
        match dunce::canonicalize(existing) {
            Ok(mut found) => {
                for part in rest.iter().rev() {
                    found.push(part);
                }
                return Ok(found);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let (Some(name), Some(parent)) = (existing.file_name(), existing.parent()) else {
                    return Err(error);
                };
                rest.push(name.to_owned());
                existing = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

/// The nearest folder of `path`, itself included, that exists.
pub(crate) fn nearest_existing(path: &Path) -> PathBuf {
    path.ancestors()
        .find(|up| up.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf())
}

/// What tells volumes apart: the device on Unix, the drive or share on
/// Windows.
fn volume_key(folder: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(metadata) = std::fs::metadata(folder) {
            return format!("dev:{}", metadata.dev());
        }
    }
    let resolved = resolved(folder).unwrap_or_else(|_| folder.to_path_buf());
    key(&resolved)
        .into_iter()
        .next()
        .unwrap_or_else(|| resolved.to_string_lossy().into_owned())
}

/// The bytes free to this user on the volume holding `folder`.
#[cfg(target_os = "macos")]
pub(crate) fn available_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `stats` a writable statfs.
    if unsafe { libc::statfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    Some((stats.f_bavail as u64).saturating_mul(stats.f_bsize as u64))
}

/// The bytes free to this user on the volume holding `folder`.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn available_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `stats` a writable statvfs.
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

/// The bytes free to this user on the volume holding `folder`.
#[cfg(windows)]
pub(crate) fn available_space(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    // SAFETY: `wide` is NUL-terminated; the other outputs may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn available_space(_: &Path) -> Option<u64> {
    None
}

/// Whether `relative` is the project's own database or one of its SQLite
/// companions, which are copied as one snapshot.
fn is_project_database(relative: &Path) -> bool {
    let database = Path::new(PROJECT_DATABASE);
    ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
        let mut name = database.as_os_str().to_owned();
        name.push(suffix);
        relative == Path::new(&name)
    })
}

/// The files and bytes copying `source` writes, links not followed.
pub(crate) fn measure(source: &Path) -> Result<(u64, u64)> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    for entry in walkdir::WalkDir::new(source).follow_links(false) {
        let entry = entry.context("Cannot read its 1.x folder")?;
        let relative = entry.path().strip_prefix(source).unwrap_or(entry.path());
        if entry.file_type().is_file() && !is_project_database(relative) {
            files += 1;
            bytes = bytes.saturating_add(entry.metadata()?.len());
        }
    }
    let database = source.join(PROJECT_DATABASE);
    if database.is_file() {
        files += 1;
        for part in sqlite_parts(&database).into_iter().flatten() {
            bytes = bytes.saturating_add(std::fs::metadata(&part).map_or(0, |m| m.len()));
        }
    }
    Ok((files, bytes))
}

/// A database's main file and, when there, its write-ahead log and its
/// rollback journal.
fn sqlite_parts(database: &Path) -> [Option<PathBuf>; 3] {
    let beside = |suffix: &str| {
        let mut name = database.as_os_str().to_owned();
        name.push(suffix);
        let path = PathBuf::from(name);
        path.is_file().then_some(path)
    };
    [
        Some(database.to_path_buf()),
        beside("-wal"),
        beside("-journal"),
    ]
}

/// The length and change time of a database's files, to tell whether it
/// changed while being copied.
fn sqlite_state(database: &Path) -> Vec<Option<(u64, std::time::SystemTime)>> {
    let mut parts = vec![database.to_path_buf()];
    for suffix in ["-wal", "-journal"] {
        let mut name = database.as_os_str().to_owned();
        name.push(suffix);
        parts.push(PathBuf::from(name));
    }
    parts
        .iter()
        .map(|part| {
            std::fs::metadata(part)
                .ok()
                .and_then(|m| Some((m.len(), m.modified().ok()?)))
        })
        .collect()
}

/// Copies a SQLite database at `source`, with its write-ahead log or
/// rollback journal when there, to `target` beside its own, without opening
/// the source: nothing is created beside it. A database another program
/// writes meanwhile is copied again, up to three times. Answers the bytes
/// copied.
pub(crate) fn snapshot_sqlite(source: &Path, target: &Path) -> Result<u64> {
    for _ in 0..3 {
        let before = sqlite_state(source);
        let mut bytes = 0;
        let mut written = Vec::new();
        for (part, suffix) in sqlite_parts(source)
            .into_iter()
            .zip(["", "-wal", "-journal"])
        {
            let Some(part) = part else { continue };
            let mut to = target.as_os_str().to_owned();
            to.push(suffix);
            let to = PathBuf::from(to);
            bytes += std::fs::copy(&part, &to)
                .with_context(|| format!("Cannot copy {}", part.display()))?;
            written.push(to);
        }
        if sqlite_state(source) == before {
            return Ok(bytes);
        }
        for path in written {
            let _ = std::fs::remove_file(path);
        }
    }
    bail!(
        "{} kept changing while it was copied; close Wisp 1.x and try again",
        source.display()
    )
}

/// A folder made for a copy, and what to remove if it does not finish.
pub(crate) struct Placed {
    pub root: PathBuf,
    /// The folders made for it, outermost first; the root is last when it
    /// was made here, and absent when it was there, empty, before.
    made: Vec<PathBuf>,
}

impl Placed {
    /// Makes `root` and the folders above it that are missing.
    pub(crate) fn make(root: &Path) -> Result<Self> {
        let mut made = Vec::new();
        for up in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if up.as_os_str().is_empty() || up.exists() {
                continue;
            }
            std::fs::create_dir(up)
                .with_context(|| format!("Cannot make the folder {}", up.display()))?;
            made.push(up.to_path_buf());
        }
        Ok(Self {
            root: root.to_path_buf(),
            made,
        })
    }

    /// Removes what was copied: the root if it was made here, else what it
    /// now holds, then the folders made above it while they are empty.
    pub(crate) fn remove(self) {
        if self.made.last() == Some(&self.root) {
            let _ = std::fs::remove_dir_all(&self.root);
        } else if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let path = entry.path();
                let _ = match entry.file_type() {
                    Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
                    _ => std::fs::remove_file(&path),
                };
            }
        }
        for folder in self.made.iter().rev() {
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// How a copy ended other than finishing.
#[derive(Debug)]
pub(crate) enum CopyStop {
    Cancelled,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for CopyStop {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

impl From<std::io::Error> for CopyStop {
    fn from(error: std::io::Error) -> Self {
        Self::Failed(error.into())
    }
}

/// The shared state of one import's copies: the cancel flag, where progress
/// is reported, the test hook, and the running totals.
pub(crate) struct CopyRun {
    pub cancel: Arc<AtomicBool>,
    pub reporter: Option<TransferReporter>,
    pub before_file: Option<Arc<BeforeFile>>,
    pub total_files: u64,
    pub total_bytes: u64,
    pub files: u64,
    pub bytes: u64,
}

impl CopyRun {
    fn step(&mut self, label: &str, relative: &Path) -> std::result::Result<(), CopyStop> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CopyStop::Cancelled);
        }
        if let Some(hook) = &self.before_file {
            hook(self.files).map_err(CopyStop::Failed)?;
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CopyStop::Cancelled);
        }
        if let Some(reporter) = &self.reporter {
            reporter.report(
                "copying",
                self.files,
                Some(self.total_files),
                self.bytes,
                Some(self.total_bytes),
                Some(&format!("{label}/{}", relative.to_string_lossy())),
            );
        }
        Ok(())
    }
}

/// Copies the folder `source` into the empty or new folder `destination`,
/// its own database as one snapshot, links as links (one pointing inside
/// the source made to point at the same place in the copy). Answers the
/// paths it could not copy: special files, and links the system refused.
pub(crate) fn copy_project(
    source: &Path,
    spelled: &Path,
    destination: &Path,
    label: &str,
    run: &mut CopyRun,
) -> std::result::Result<Vec<String>, CopyStop> {
    let mut skipped = Vec::new();
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .sort_by_file_name()
    {
        let entry = entry.map_err(anyhow::Error::from)?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(anyhow::Error::from)?;
        if relative.as_os_str().is_empty() || is_project_database(relative) {
            continue;
        }
        let target = destination.join(relative);
        let kind = entry.file_type();
        if kind.is_dir() {
            if run.cancel.load(Ordering::Relaxed) {
                return Err(CopyStop::Cancelled);
            }
            std::fs::create_dir(&target)
                .with_context(|| format!("Cannot make {}", target.display()))?;
        } else if kind.is_file() {
            run.step(label, relative)?;
            let copied = std::fs::copy(entry.path(), &target)
                .with_context(|| format!("Cannot copy {}", relative.display()))?;
            run.files += 1;
            run.bytes = run.bytes.saturating_add(copied);
        } else if kind.is_symlink() {
            if copy_link(entry.path(), &[source, spelled], destination, &target).is_err() {
                skipped.push(relative.to_string_lossy().into_owned());
            }
        } else {
            skipped.push(relative.to_string_lossy().into_owned());
        }
    }
    let database = source.join(PROJECT_DATABASE);
    if database.is_file() {
        let relative = Path::new(PROJECT_DATABASE);
        run.step(label, relative)?;
        let target = destination.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let copied = snapshot_sqlite(&database, &target)?;
        run.files += 1;
        run.bytes = run.bytes.saturating_add(copied);
    }
    if run.cancel.load(Ordering::Relaxed) {
        return Err(CopyStop::Cancelled);
    }
    Ok(skipped)
}

/// Makes `target` a link like `link`; a link to an absolute place inside
/// the source (under any of its `roots` spellings) points at the same place
/// in `destination` instead.
fn copy_link(
    link: &Path,
    roots: &[&Path],
    destination: &Path,
    target: &Path,
) -> std::io::Result<()> {
    let mut to = std::fs::read_link(link)?;
    if to.is_absolute() {
        if let Some(rest) = roots.iter().find_map(|root| to.strip_prefix(root).ok()) {
            to = destination.join(rest);
        }
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&to, target)
    }
    #[cfg(windows)]
    {
        if std::fs::metadata(link).is_ok_and(|metadata| metadata.is_dir()) {
            std::os::windows::fs::symlink_dir(&to, target)
        } else {
            std::os::windows::fs::symlink_file(&to, target)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (to, target);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
