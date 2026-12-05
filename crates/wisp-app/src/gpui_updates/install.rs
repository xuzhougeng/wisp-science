//! Native macOS bundle installation. Authentication happens before this API;
//! archive inspection and staging happen before the installed bundle moves.
//! Commands are injectable so Windows/Linux can test the complete transaction.
use super::VerifiedPackage;
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsString,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};

mod authorization;

const BUNDLE: &str = "wisp-science-gpui.app";
const IDENTIFIER: &str = "science.wisp-science.gpui";
const EXECUTABLE: &str = "Contents/MacOS/wisp-gpui";
const PLIST: &str = "Contents/Info.plist";
const SIGNATURE: &str = "Contents/_CodeSignature/CodeResources";
const MAX_EXPANDED: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Link,
}

fn entry_path(name: &str) -> Result<String> {
    ensure!(
        !name.contains(['\\', ':']) && !name.chars().any(char::is_control),
        "The update contains an invalid archive path"
    );
    let name = name.strip_suffix('/').unwrap_or(name);
    ensure!(
        !name.is_empty() && name.split('/').all(|part| !matches!(part, "" | "." | "..")),
        "The update archive path escapes its bundle"
    );
    let parts: Vec<_> = name.split('/').collect();
    let native = parts[0] == BUNDLE;
    // ditto's optional AppleDouble resource metadata belongs only to this app.
    let metadata = parts[0] == "__MACOSX"
        && (parts.len() == 1 || parts[1] == BUNDLE || parts[1] == format!("._{BUNDLE}"));
    ensure!(
        native || metadata,
        "The update archive contains a different application"
    );
    Ok(name.into())
}

/// Walk link targets component by component (including links reached along
/// the way). Lexically normalizing `link/..` first would miss an escape.
fn resolve_link(name: &str, links: &BTreeMap<String, String>) -> Result<()> {
    let mut resolved: Vec<String> = name.split('/').map(str::to_owned).collect();
    resolved.pop();
    let mut pending: VecDeque<_> = links[name].split('/').map(str::to_owned).collect();
    let mut expanded = 0;
    while let Some(part) = pending.pop_front() {
        match part.as_str() {
            "" | "." => {}
            ".." => {
                ensure!(resolved.len() > 1, "An update symlink escapes its bundle");
                resolved.pop();
            }
            _ => {
                resolved.push(part);
                if let Some(target) = links.get(&resolved.join("/").to_lowercase()) {
                    expanded += 1;
                    ensure!(expanded <= 40, "The update contains cyclic symlinks");
                    resolved.pop();
                    for part in target.split('/').rev() {
                        pending.push_front(part.into());
                    }
                }
            }
        }
    }
    ensure!(
        resolved
            .first()
            .is_some_and(|root| root.eq_ignore_ascii_case(BUNDLE)),
        "An update symlink escapes its bundle"
    );
    Ok(())
}

/// Validate all entries before ditto gets the ZIP. Resource limits also apply
/// while inflating entries, so declared sizes alone are never trusted.
pub fn validate_archive(bytes: &[u8]) -> Result<()> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .context("The native update is not a ZIP archive")?;
    ensure!(
        zip.len() <= MAX_ENTRIES,
        "The update archive has too many entries"
    );
    let mut entries = BTreeMap::new();
    let mut links = BTreeMap::new();
    let mut required_names = std::collections::BTreeSet::new();
    let mut expanded = 0u64;
    for index in 0..zip.len() {
        let mut file = zip
            .by_index(index)
            .context("Could not read an update archive entry")?;
        let name = entry_path(file.name())?;
        let key = name.to_lowercase();
        required_names.insert(name.clone());
        let mode = file.unix_mode().unwrap_or(0);
        let kind = match mode & 0o170000 {
            0o120000 => Kind::Link,
            0 | 0o100000 | 0o040000 => {
                if file.is_dir() {
                    Kind::Directory
                } else {
                    Kind::File
                }
            }
            _ => bail!("The update archive contains a special file"),
        };
        ensure!(
            entries.insert(key.clone(), kind).is_none(),
            "The update archive contains duplicate paths"
        );
        let remaining = MAX_EXPANDED
            .checked_sub(expanded)
            .context("The expanded update is too large")?;
        ensure!(file.size() <= remaining, "The expanded update is too large");
        if name == format!("{BUNDLE}/{EXECUTABLE}") {
            ensure!(
                kind == Kind::File && mode & 0o111 != 0,
                "The update executable is missing its executable permission"
            );
        }
        if kind == Kind::Link {
            ensure!(
                name.starts_with(&format!("{BUNDLE}/")),
                "Update metadata cannot contain symlinks"
            );
            ensure!(file.size() <= 4096, "The update symlink is too long");
            let mut target = String::new();
            (&mut file).take(4097).read_to_string(&mut target)?;
            ensure!(
                !target.is_empty()
                    && target.len() <= 4096
                    && !target.starts_with('/')
                    && !target.contains(['\\', ':'])
                    && !target.chars().any(char::is_control),
                "The update symlink target is invalid"
            );
            expanded += target.len() as u64;
            links.insert(key, target);
        } else {
            let expected = file.size();
            let copied = std::io::copy(&mut (&mut file).take(remaining + 1), &mut std::io::sink())?;
            ensure!(
                copied == expected && copied <= remaining,
                "The expanded update size is invalid"
            );
            expanded += copied;
        }
    }
    for (name, _) in &entries {
        let mut parent = name.as_str();
        while let Some((prefix, _)) = parent.rsplit_once('/') {
            if let Some(kind) = entries.get(prefix) {
                ensure!(
                    *kind == Kind::Directory,
                    "An update entry has a file or symlink parent"
                );
            }
            parent = prefix;
        }
    }
    for name in links.keys() {
        resolve_link(name, &links)?;
    }
    for required in [EXECUTABLE, PLIST, SIGNATURE] {
        ensure!(
            required_names.contains(&format!("{BUNDLE}/{required}"))
                && entries.get(&format!("{BUNDLE}/{required}").to_lowercase()) == Some(&Kind::File),
            "The update bundle is incomplete: {required}"
        );
    }
    Ok(())
}

/// Locate only the running native bundle, allowing a user-renamed .app.
fn current_bundle(executable: &Path) -> Result<PathBuf> {
    let executable =
        std::fs::canonicalize(executable).context("Could not locate the running application")?;
    ensure!(
        executable.file_name().is_some_and(|n| n == "wisp-gpui"),
        "Install a packaged GPUI app before updating"
    );
    let macos = executable
        .parent()
        .context("Missing app executable folder")?;
    let contents = macos.parent().context("Missing app contents folder")?;
    let bundle = contents.parent().context("Missing app bundle")?;
    ensure!(
        macos.file_name().is_some_and(|n| n == "MacOS")
            && contents.file_name().is_some_and(|n| n == "Contents")
            && bundle.extension().is_some_and(|e| e == "app"),
        "Install a packaged GPUI app before updating"
    );
    ensure!(
        !bundle
            .components()
            .any(|p| p.as_os_str() == "AppTranslocation"),
        "Move Wisp Science GPUI to Applications and reopen it before updating"
    );
    Ok(bundle.into())
}

/// No shell interpolation: programs receive paths as separate arguments.
/// Successful command output combines stdout and stderr (codesign uses stderr).
pub trait Commands: Send + Sync {
    fn run(&self, program: &str, args: &[OsString]) -> Result<String>;
}

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn plist(commands: &dyn Commands, bundle: &Path, key: &str) -> Result<String> {
    let mut args = args(&["-extract", key, "raw", "-o", "-"]);
    args.push(bundle.join(PLIST).into());
    Ok(commands.run("/usr/bin/plutil", &args)?.trim().into())
}

fn verify_bundle(commands: &dyn Commands, bundle: &Path) -> Result<String> {
    let mut verify = args(&["--verify", "--deep", "--strict"]);
    verify.push(bundle.into());
    commands
        .run("/usr/bin/codesign", &verify)
        .context("The app's code signature did not verify")?;
    ensure!(
        plist(commands, bundle, "CFBundleIdentifier")? == IDENTIFIER
            && plist(commands, bundle, "CFBundleExecutable")? == "wisp-gpui",
        "The bundle is not Wisp Science GPUI"
    );
    let mut details = args(&["--display", "--verbose=4"]);
    details.push(bundle.into());
    let details = commands.run("/usr/bin/codesign", &details)?;
    let team = details
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .filter(|team| {
            team.len() == 10
                && team
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
        .context("The app is not signed with a Developer ID")?;
    ensure!(
        details
            .lines()
            .any(|line| line == format!("Identifier={IDENTIFIER}")),
        "The app's signed identifier is incorrect"
    );
    Ok(team.into())
}

fn version_numbers(text: &str) -> Result<[u64; 3]> {
    let parts = text
        .trim()
        .split('.')
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(
        (2..=3).contains(&parts.len()),
        "The macOS version is invalid"
    );
    Ok([parts[0], parts[1], *parts.get(2).unwrap_or(&0)])
}

/// Read Mach-O headers directly; an end user's Mac need not have Xcode/lipo.
fn verify_architecture(path: &Path, target: &str) -> Result<()> {
    let file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    verify_macho(file, length, target)
}

/// A sequential reader also checks the immutable, authenticated ZIP entry
/// before authorization; no developer tools or writable staging file is trusted.
fn verify_macho(mut file: impl Read, length: u64, target: &str) -> Result<()> {
    let wanted = match target {
        "darwin-aarch64" => 0x0100_000c,
        "darwin-x86_64" => 0x0100_0007,
        _ => bail!("Unsupported update architecture"),
    };
    let mut header = [0u8; 8];
    file.read_exact(&mut header)
        .context("The update executable is not a Mach-O binary")?;
    let u32_at = |bytes: &[u8], little| {
        if little {
            u32::from_le_bytes(bytes.try_into().unwrap())
        } else {
            u32::from_be_bytes(bytes.try_into().unwrap())
        }
    };
    let thin = |bytes: &[u8]| match &bytes[..4] {
        [0xcf, 0xfa, 0xed, 0xfe] => Some(u32_at(&bytes[4..8], true)),
        [0xfe, 0xed, 0xfa, 0xcf] => Some(u32_at(&bytes[4..8], false)),
        _ => None,
    };
    if let Some(arch) = thin(&header) {
        ensure!(
            length >= 32 && arch == wanted,
            "The app cannot run on this architecture"
        );
        return Ok(());
    }
    let (little, wide) = match &header[..4] {
        [0xca, 0xfe, 0xba, 0xbe] => (false, false),
        [0xbe, 0xba, 0xfe, 0xca] => (true, false),
        [0xca, 0xfe, 0xba, 0xbf] => (false, true),
        [0xbf, 0xba, 0xfe, 0xca] => (true, true),
        _ => bail!("The update executable is not a supported Mach-O binary"),
    };
    let count = u32_at(&header[4..], little) as usize;
    ensure!(
        (1..=16).contains(&count),
        "The universal executable has an invalid architecture table"
    );
    let entry_size = if wide { 32 } else { 20 };
    let table_end = 8 + count * entry_size;
    let mut table = vec![0; count * entry_size];
    file.read_exact(&mut table)?;
    for entry in table.chunks_exact(entry_size) {
        if u32_at(&entry[..4], little) != wanted {
            continue;
        }
        let (offset, size) = if wide {
            let parse = |bytes: &[u8]| {
                if little {
                    u64::from_le_bytes(bytes.try_into().unwrap())
                } else {
                    u64::from_be_bytes(bytes.try_into().unwrap())
                }
            };
            (parse(&entry[8..16]), parse(&entry[16..24]))
        } else {
            (
                u32_at(&entry[8..12], little) as u64,
                u32_at(&entry[12..16], little) as u64,
            )
        };
        ensure!(
            offset >= table_end as u64
                && size >= 32
                && offset.checked_add(size).is_some_and(|end| end <= length),
            "The universal executable has an invalid slice"
        );
        let skip = offset - table_end as u64;
        ensure!(
            std::io::copy(&mut file.by_ref().take(skip), &mut std::io::sink())? == skip,
            "The universal executable slice is truncated"
        );
        file.read_exact(&mut header)?;
        ensure!(
            thin(&header) == Some(wanted),
            "The universal executable's architecture does not match its slice"
        );
        return Ok(());
    }
    bail!("The app cannot run on this architecture")
}

fn verify_staged(
    commands: &dyn Commands,
    staged: &Path,
    package: &VerifiedPackage,
    team: &str,
) -> Result<()> {
    ensure!(
        verify_bundle(commands, staged)? == team,
        "The update is signed by a different developer"
    );
    ensure!(
        plist(commands, staged, "CFBundleShortVersionString")? == package.update().version()
            && plist(commands, staged, "CFBundleVersion")? == package.update().version(),
        "The app version does not match the signed update manifest"
    );
    verify_architecture(&staged.join(EXECUTABLE), package.update().target())?;
    let required = version_numbers(&plist(commands, staged, "LSMinimumSystemVersion")?)?;
    let current = version_numbers(&commands.run("/usr/bin/sw_vers", &args(&["-productVersion"]))?)?;
    ensure!(
        current >= required,
        "The update requires a newer version of macOS"
    );
    Ok(())
}

fn verify_tree(root: &Path) -> Result<()> {
    ensure!(
        !std::fs::symlink_metadata(root)?.file_type().is_symlink(),
        "The extracted app is a symlink"
    );
    let canonical = std::fs::canonicalize(root)?;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            ensure!(
                std::fs::canonicalize(entry.path())?.starts_with(&canonical),
                "An extracted file leaves the app bundle"
            );
            if kind.is_dir() {
                pending.push(entry.path());
            } else {
                ensure!(
                    kind.is_file() || kind.is_symlink(),
                    "The extracted app contains a special file"
                );
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct Installed {
    /// Capture this before replacing the bundle; current_exe after a rename
    /// may refer to the backup instead. Relaunch this original .app path.
    pub bundle: PathBuf,
    /// A verified replacement with an old bundle that could not be removed.
    pub retained_backup: Option<PathBuf>,
}

/// A failed rollback must retain the staging directory containing the old app.
fn replace(
    current: &Path,
    staged: &Path,
    backup: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    rename(current, backup).context("Could not prepare the installed app for replacement")?;
    if let Err(error) = rename(staged, current) {
        if let Err(rollback) = rename(backup, current) {
            bail!("Could not install ({error}) or restore the previous app ({rollback}). The previous app is kept at {}. Restore it there or install a GPUI archive from Releases.", backup.display());
        }
        bail!("Could not install the update: {error}. The previous app was restored.");
    }
    Ok(())
}

/// Called only after the user confirms Install and restart and the host's
/// activity gate is held. The macOS host supplies native commands; tests fake
/// them. This function does not quit the process or choose a project/data path.
pub fn install(
    package: &VerifiedPackage,
    executable: &Path,
    commands: &dyn Commands,
) -> Result<Installed> {
    validate_archive(package.bytes())?;
    let current = current_bundle(executable)?;
    let team = verify_bundle(commands, &current)?;
    let (work, lock, elevated) = authorization::stage(&current)?;
    let archive = work.path().join("update.zip");
    std::fs::write(&archive, package.bytes())?;
    let expanded = work.path().join("expanded");
    std::fs::create_dir(&expanded)?;
    commands.run(
        "/usr/bin/ditto",
        &[
            "-x".into(),
            "-k".into(),
            "--rsrc".into(),
            "--extattr".into(),
            archive.clone().into(),
            expanded.clone().into(),
        ],
    )?;
    let staged = expanded.join(BUNDLE);
    verify_tree(&staged)?;
    verify_staged(commands, &staged, package, &team)?;
    if elevated {
        return authorization::install(package, &current, &archive, &team, commands);
    }
    let backup = work.path().join("previous.app");
    if let Err(error) = replace(&current, &staged, &backup, &|a, b| std::fs::rename(a, b)) {
        if backup.exists() {
            let _ = work.keep();
        } else if authorization::permission_denied(&error) {
            // An ACL can allow staging but deny replacing this app. The old
            // app is still present (or was rolled back) before authorization.
            drop(lock);
            return authorization::install(package, &current, &archive, &team, commands);
        }
        return Err(error);
    }
    let retained_backup = match work.close() {
        Ok(()) => None,
        Err(_) => backup.try_exists().unwrap_or(true).then_some(backup),
    };
    Ok(Installed {
        bundle: current,
        retained_backup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{io::Write, sync::Mutex};
    use zip::write::SimpleFileOptions;

    fn macho(cpu: u32) -> Vec<u8> {
        let mut bytes = vec![0; 32];
        bytes[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
        bytes.extend_from_slice(b"new executable");
        bytes
    }

    pub(super) fn zip_with(extra: impl FnOnce(&mut zip::ZipWriter<Cursor<Vec<u8>>>)) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body, mode) in [
            (EXECUTABLE, macho(0x0100_000c), 0o755),
            (PLIST, b"plist".to_vec(), 0o644),
            (SIGNATURE, b"signature".to_vec(), 0o644),
        ] {
            zip.start_file(
                format!("{BUNDLE}/{name}"),
                SimpleFileOptions::default().unix_permissions(mode),
            )
            .unwrap();
            zip.write_all(&body).unwrap();
        }
        extra(&mut zip);
        zip.finish().unwrap().into_inner()
    }

    pub(super) fn package(bytes: Vec<u8>) -> VerifiedPackage {
        let candidate = super::super::VerifiedUpdate {
            version: "9.8.7".into(),
            target: "darwin-aarch64".into(),
            notes: String::new(),
            package: wisp_dto::native_updates::Package {
                url: String::new(),
                size: bytes.len() as u64,
                sha256: hex::encode(Sha256::digest(&bytes)),
            },
        };
        candidate.verify_package(bytes).unwrap()
    }

    #[test]
    fn archive_accepts_only_a_complete_native_bundle_and_confined_links() {
        assert!(validate_archive(&zip_with(|_| {})).is_ok());
        let links = zip_with(|zip| {
            zip.add_symlink(
                format!("{BUNDLE}/Contents/Resources/Link"),
                "../Info.plist",
                SimpleFileOptions::default(),
            )
            .unwrap();
            zip.add_directory("__MACOSX/", SimpleFileOptions::default())
                .unwrap();
            zip.start_file(
                format!("__MACOSX/{BUNDLE}/Contents/._Info.plist"),
                SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"metadata").unwrap();
        });
        assert!(validate_archive(&links).is_ok());
        let empty = zip::ZipWriter::new(Cursor::new(Vec::<u8>::new()))
            .finish()
            .unwrap()
            .into_inner();
        assert!(validate_archive(&empty).is_err());
        assert!(validate_archive(b"not a zip").is_err());
    }

    #[test]
    fn archive_rejects_traversal_aliases_link_cycles_and_files_under_links() {
        for path in [
            "../outside",
            "/outside",
            "C:/outside",
            "wisp-science.app/other",
            "wisp-science-gpui.app/../outside",
            "wisp-science-gpui.app/Contents/./other",
            "wisp-science-gpui.app/Contents\\other",
            "wisp-science-gpui.app/Contents:other",
            "wisp-science-gpui.app/Contents/INFO.plist",
        ] {
            let bytes = zip_with(|zip| {
                zip.start_file(path, SimpleFileOptions::default()).unwrap();
                zip.write_all(b"bad").unwrap();
            });
            assert!(validate_archive(&bytes).is_err(), "{path}");
        }
        for target in [
            "../../../outside",
            "/tmp/outside",
            "C:\\outside",
            "loop",
            "../Resources/loop",
        ] {
            let bytes = zip_with(|zip| {
                zip.add_symlink(
                    format!("{BUNDLE}/Contents/Resources/loop"),
                    target,
                    SimpleFileOptions::default(),
                )
                .unwrap();
            });
            assert!(validate_archive(&bytes).is_err(), "{target}");
        }
        let child_of_link = zip_with(|zip| {
            zip.add_symlink(
                format!("{BUNDLE}/Contents/Resources/alias"),
                "..",
                SimpleFileOptions::default(),
            )
            .unwrap();
            zip.start_file(
                format!("{BUNDLE}/Contents/Resources/alias/data"),
                SimpleFileOptions::default(),
            )
            .unwrap();
        });
        assert!(validate_archive(&child_of_link).is_err());
        // Resolving A/../.. must follow A first, not normalize it away.
        let escape = zip_with(|zip| {
            zip.add_symlink(
                format!("{BUNDLE}/Contents/Resources/A"),
                "../..",
                SimpleFileOptions::default(),
            )
            .unwrap();
            zip.add_symlink(
                format!("{BUNDLE}/Contents/Resources/B"),
                "A/../outside",
                SimpleFileOptions::default(),
            )
            .unwrap();
        });
        assert!(validate_archive(&escape).is_err());
    }

    struct Fake {
        current: PathBuf,
        fault: &'static str,
        calls: Mutex<Vec<(String, Vec<OsString>)>>,
    }
    impl Commands for Fake {
        fn run(&self, program: &str, args: &[OsString]) -> Result<String> {
            self.calls
                .lock()
                .unwrap()
                .push((program.into(), args.into()));
            let at = |i: usize| args[i].to_string_lossy().into_owned();
            let staged = args
                .last()
                .is_some_and(|p| !Path::new(p).starts_with(&self.current));
            match program {
                "/usr/bin/ditto" => {
                    if self.fault == "extract" {
                        bail!("fake extraction failure");
                    }
                    let bytes = std::fs::read(Path::new(&args[4]))?;
                    zip::ZipArchive::new(Cursor::new(bytes))?.extract(Path::new(&args[5]))?;
                    if self.fault == "arch" {
                        std::fs::write(
                            Path::new(&args[5]).join(BUNDLE).join(EXECUTABLE),
                            macho(0x0100_0007),
                        )?;
                    }
                    Ok(String::new())
                }
                "/usr/bin/codesign" if at(0) == "--verify" => {
                    ensure!(
                        !(staged && self.fault == "signature"),
                        "fake signature failure"
                    );
                    Ok(String::new())
                }
                "/usr/bin/codesign" => Ok(format!(
                    "Identifier={IDENTIFIER}\nTeamIdentifier={}\n",
                    if staged && self.fault == "team" {
                        "OTHER12345"
                    } else {
                        "WISP123456"
                    }
                )),
                "/usr/bin/plutil" => Ok(match at(1).as_str() {
                    "CFBundleIdentifier" if staged && self.fault == "identifier" => {
                        "science.wisp-science"
                    }
                    "CFBundleIdentifier" => IDENTIFIER,
                    "CFBundleExecutable" => "wisp-gpui",
                    "CFBundleVersion" | "CFBundleShortVersionString" if self.fault == "version" => {
                        "9.8.6"
                    }
                    "CFBundleVersion" | "CFBundleShortVersionString" => "9.8.7",
                    "LSMinimumSystemVersion" if self.fault == "os" => "99.0",
                    "LSMinimumSystemVersion" => "11.0",
                    key => panic!("unexpected plist key: {key}"),
                }
                .into()),
                "/usr/bin/sw_vers" => Ok("15.2.1".into()),
                _ => panic!("unexpected native command: {program}"),
            }
        }
    }

    fn installed_fixture(fault: &'static str) -> (tempfile::TempDir, Fake, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("Wisp's $draft.app");
        let executable = current.join(EXECUTABLE);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "old executable").unwrap();
        // Canonical spelling includes Windows' verbatim prefix in these tests.
        let current = std::fs::canonicalize(current).unwrap();
        let fake = Fake {
            current,
            fault,
            calls: Mutex::default(),
        };
        std::fs::write(root.path().join("research.txt"), "project data").unwrap();
        (root, fake, executable)
    }

    #[test]
    fn verified_install_preserves_the_original_path_and_replaces_only_the_bundle() {
        let (root, fake, executable) = installed_fixture("");
        let installed = install(&package(zip_with(|_| {})), &executable, &fake).unwrap();
        assert_eq!(installed.bundle, fake.current);
        assert!(installed.retained_backup.is_none());
        assert_eq!(std::fs::read(executable).unwrap(), macho(0x0100_000c));
        assert_eq!(
            std::fs::read_to_string(root.path().join("research.txt")).unwrap(),
            "project data"
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
        assert!(fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(program, _)| !program.ends_with("sh")));
    }

    #[test]
    fn extraction_identity_version_architecture_and_os_failures_leave_the_old_app_intact() {
        for fault in [
            "extract",
            "signature",
            "team",
            "identifier",
            "version",
            "arch",
            "os",
        ] {
            let (root, fake, executable) = installed_fixture(fault);
            assert!(
                install(&package(zip_with(|_| {})), &executable, &fake).is_err(),
                "{fault}"
            );
            assert_eq!(
                std::fs::read_to_string(executable).unwrap(),
                "old executable",
                "{fault}"
            );
            assert_eq!(
                std::fs::read_dir(root.path()).unwrap().count(),
                2,
                "{fault}"
            );
        }
    }

    #[test]
    fn invalid_archive_and_unbundled_app_never_run_install_commands() {
        let (root, fake, executable) = installed_fixture("");
        assert!(install(&package(b"not zip".to_vec()), &executable, &fake).is_err());
        assert!(fake.calls.lock().unwrap().is_empty());
        let loose = root.path().join("wisp-gpui");
        std::fs::write(&loose, "program").unwrap();
        assert!(install(&package(zip_with(|_| {})), &loose, &fake).is_err());
        assert!(fake.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_replacement_restores_the_app_and_a_failed_rollback_keeps_the_backup() {
        for fail_at in [1, 2, 3] {
            let root = tempfile::tempdir().unwrap();
            let current = root.path().join("current.app");
            let staged = root.path().join("staged.app");
            let backup = root.path().join("previous.app");
            std::fs::create_dir(&current).unwrap();
            std::fs::create_dir(&staged).unwrap();
            std::fs::write(current.join("version"), "old").unwrap();
            let calls = std::cell::Cell::new(0);
            let result = replace(&current, &staged, &backup, &|a, b| {
                let call = calls.get() + 1;
                calls.set(call);
                if call == fail_at || (fail_at == 3 && call == 2) {
                    return Err(std::io::Error::other("injected rename failure"));
                }
                std::fs::rename(a, b)
            });
            assert!(result.is_err());
            let saved = if fail_at == 3 { &backup } else { &current };
            assert_eq!(
                std::fs::read_to_string(saved.join("version")).unwrap(),
                "old"
            );
            if fail_at == 3 {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains(backup.to_str().unwrap()));
            }
        }
    }

    #[test]
    fn binary_architecture_checks_thin_and_universal_slices_without_developer_tools() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("program");
        for (cpu, target, other) in [
            (0x0100_000c, "darwin-aarch64", "darwin-x86_64"),
            (0x0100_0007, "darwin-x86_64", "darwin-aarch64"),
        ] {
            std::fs::write(&exe, macho(cpu)).unwrap();
            assert!(verify_architecture(&exe, target).is_ok());
            assert!(verify_architecture(&exe, other).is_err());
            let body = macho(cpu);
            let mut universal = vec![0; 28];
            universal[..4].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe]);
            universal[4..8].copy_from_slice(&1u32.to_be_bytes());
            universal[8..12].copy_from_slice(&cpu.to_be_bytes());
            universal[16..20].copy_from_slice(&28u32.to_be_bytes());
            universal[20..24].copy_from_slice(&(body.len() as u32).to_be_bytes());
            universal.extend(body);
            std::fs::write(&exe, &universal).unwrap();
            assert!(verify_architecture(&exe, target).is_ok());
            assert!(verify_architecture(&exe, other).is_err());
            universal[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
            std::fs::write(&exe, universal).unwrap();
            assert!(verify_architecture(&exe, target).is_err());
        }
        for bad in [
            b"not Mach-O".to_vec(),
            vec![0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1],
            vec![0xca, 0xfe, 0xba, 0xbe, 255, 255, 255, 255],
        ] {
            std::fs::write(&exe, bad).unwrap();
            assert!(verify_architecture(&exe, "darwin-aarch64").is_err());
        }
    }
}
