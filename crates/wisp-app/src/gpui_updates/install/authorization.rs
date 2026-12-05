//! One-shot macOS authorization. No password enters Wisp and no privileged
//! daemon is installed. The script receives fixed code and separately quoted
//! arguments, and revalidates a root-owned copy before touching the old app.
use super::*;
use sha2::{Digest, Sha256};

const TRANSACTION: &str = include_str!("authorize_install.sh");
const AUTHORIZE: &str = r#"on run argv
    set commandText to "/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin /bin/sh -c " & quoted form of (item 1 of argv) & " wisp-gpui-update"
    repeat with i from 2 to count of argv
        set commandText to commandText & " " & quoted form of (item i of argv)
    end repeat
    return do shell script commandText with administrator privileges without altering line endings
end run"#;

fn lock_path(current: &Path) -> PathBuf {
    let key = hex::encode(Sha256::digest(current.to_string_lossy().as_bytes()));
    current
        .parent()
        .unwrap()
        .join(format!(".wisp-gpui-update-lock-{}", &key[..24]))
}

pub(super) struct DirectoryLock(PathBuf);
impl DirectoryLock {
    fn acquire(current: &Path) -> Result<Self> {
        let path = lock_path(current);
        std::fs::create_dir(&path).with_context(|| format!(
            "Another update may be in progress. If no Wisp updater is running, remove the stale lock at {} before retrying", path.display()))?;
        Ok(Self(path))
    }
}
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

pub(super) fn permission_denied(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

pub(super) fn stage(current: &Path) -> Result<(tempfile::TempDir, Option<DirectoryLock>, bool)> {
    let beside = || -> Result<_> {
        let lock = DirectoryLock::acquire(current)?;
        let work = tempfile::Builder::new()
            .prefix(".wisp-gpui-update-")
            .tempdir_in(current.parent().context("Missing installation directory")?)?;
        Ok((work, Some(lock), false))
    };
    match beside() {
        Ok(work) => Ok(work),
        Err(error) if permission_denied(&error) => Ok((
            tempfile::Builder::new()
                .prefix("wisp-gpui-verified-update-")
                .tempdir()?,
            None,
            true,
        )),
        Err(error) => Err(error),
    }
}

/// Architecture and the executable digest come from signed immutable bytes,
/// not the user-writable extracted app. The privileged copy must match both.
fn executable_digest(package: &VerifiedPackage) -> Result<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(package.bytes()))?;
    let name = format!("{BUNDLE}/{EXECUTABLE}");
    {
        let mut binary = zip.by_name(&name)?;
        let size = binary.size();
        verify_macho(&mut binary, size, package.update().target())?;
    }
    let mut binary = zip.by_name(&name)?;
    let mut digest = Sha256::new();
    std::io::copy(&mut binary, &mut digest)?;
    Ok(hex::encode(digest.finalize()))
}

struct Plan {
    arguments: Vec<OsString>,
    backup: PathBuf,
}
impl Plan {
    fn new(
        package: &VerifiedPackage,
        current: &Path,
        archive: &Path,
        team: &str,
        current_version: &str,
    ) -> Result<Self> {
        ensure!(
            team.len() == 10
                && team
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
            "Invalid Developer ID"
        );
        current.parent().context("Missing installation directory")?;
        let work = Path::new("/private/var/tmp").join(format!(
            ".wisp-gpui-update-{}",
            uuid::Uuid::new_v4().simple()
        ));
        Ok(Self {
            backup: work.join("previous.app"),
            arguments: vec![
                "-e".into(),
                AUTHORIZE.into(),
                TRANSACTION.replace("\r\n", "\n").into(),
                current.as_os_str().into(),
                archive.as_os_str().into(),
                work.into(),
                lock_path(current).into(),
                package.update().package().sha256.clone().into(),
                package.update().package().size.to_string().into(),
                executable_digest(package)?.into(),
                team.into(),
                package.update().version().into(),
                current_version.into(),
            ],
        })
    }
}

pub(super) fn install(
    package: &VerifiedPackage,
    current: &Path,
    archive: &Path,
    team: &str,
    commands: &dyn Commands,
) -> Result<Installed> {
    let version = plist(commands, current, "CFBundleVersion")?;
    let plan = Plan::new(package, current, archive, team, &version)?;
    let result = commands.run("/usr/bin/osascript", &plan.arguments)
        .context("Administrator authorization or installation did not finish. Wisp does not collect your password; canceling leaves the verified download ready to retry")?;
    let retained_backup = match result.trim() {
        "WISP_GPUI_INSTALLED" => None,
        "WISP_GPUI_INSTALLED_BACKUP_RETAINED" => Some(plan.backup),
        _ => bail!("The authorized installer returned an unknown result. Check the app at {} before retrying", current.display()),
    };
    Ok(Installed {
        bundle: current.into(),
        retained_backup,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{package, zip_with};
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn authorization_keeps_script_and_unusual_paths_in_separate_arguments() {
        let package = package(zip_with(|_| {}));
        let current = Path::new("/Applications/Wisp's $(echo bad); 中文.app");
        let archive = Path::new("/tmp/Wisp's \narchive.zip");
        let plan = Plan::new(&package, current, archive, "WISP123456", "1.0.0").unwrap();
        assert_eq!(plan.arguments.len(), 13);
        assert_eq!(plan.arguments[0], "-e");
        assert!(plan.arguments[1]
            .to_str()
            .unwrap()
            .contains("quoted form of (item i of argv)"));
        assert_eq!(plan.arguments[3], current.as_os_str());
        assert_eq!(plan.arguments[4], archive.as_os_str());
        assert!(!plan.arguments[2].to_str().unwrap().contains("echo bad"));
        assert_eq!(
            plan.arguments[7],
            package.update().package().sha256.as_str()
        );
        assert_eq!(
            plan.arguments[8],
            package.bytes().len().to_string().as_str()
        );
        assert_eq!(plan.arguments[9].to_str().unwrap().len(), 64);
        assert_eq!(plan.arguments[10], "WISP123456");
        assert_eq!(plan.arguments[11], "9.8.7");
        assert_eq!(plan.arguments[12], "1.0.0");
        assert_eq!(plan.backup.file_name().unwrap(), "previous.app");
        assert_eq!(
            plan.backup.parent().unwrap().parent().unwrap(),
            Path::new("/private/var/tmp")
        );
        assert!(plan.arguments[1]
            .to_str()
            .unwrap()
            .contains("/usr/bin/env -i"));
        assert!(Plan::new(&package, current, archive, "bad\" identity", "1.0.0").is_err());
    }

    #[test]
    fn authorization_checks_architecture_in_the_signed_bytes_before_prompting() {
        let mut package = package(zip_with(|_| {}));
        package.update.target = "darwin-x86_64".into();
        assert!(executable_digest(&package).is_err());
        package.update.target = "darwin-aarch64".into();
        assert!(executable_digest(&package).is_ok());
    }

    struct Approval {
        response: Option<&'static str>,
        calls: Mutex<Vec<String>>,
    }
    impl Commands for Approval {
        fn run(&self, program: &str, _: &[OsString]) -> Result<String> {
            self.calls.lock().unwrap().push(program.into());
            match program {
                "/usr/bin/plutil" => Ok("1.0.0".into()),
                "/usr/bin/osascript" => self
                    .response
                    .map(str::to_owned)
                    .context("User canceled (-128)"),
                _ => panic!("unexpected native command {program}"),
            }
        }
    }

    #[test]
    fn canceled_authorization_leaves_the_download_and_current_app_untouched() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("Wisp.app");
        std::fs::create_dir(&current).unwrap();
        std::fs::write(current.join("old"), "keep").unwrap();
        let package = package(zip_with(|_| {}));
        let archive = root.path().join("update.zip");
        std::fs::write(&archive, package.bytes()).unwrap();
        let approval = Approval {
            response: None,
            calls: Mutex::default(),
        };
        assert!(install(&package, &current, &archive, "WISP123456", &approval).is_err());
        assert_eq!(std::fs::read(current.join("old")).unwrap(), b"keep");
        assert_eq!(std::fs::read(&archive).unwrap(), package.bytes());
        assert_eq!(
            *approval.calls.lock().unwrap(),
            ["/usr/bin/plutil", "/usr/bin/osascript"]
        );
        for (reply, retained) in [
            ("WISP_GPUI_INSTALLED", false),
            ("WISP_GPUI_INSTALLED_BACKUP_RETAINED", true),
        ] {
            let approval = Approval {
                response: Some(reply),
                calls: Mutex::default(),
            };
            let done = install(&package, &current, &archive, "WISP123456", &approval).unwrap();
            assert_eq!(done.bundle, current);
            assert_eq!(done.retained_backup.is_some(), retained);
        }
        let unknown = Approval {
            response: Some("unknown"),
            calls: Mutex::default(),
        };
        assert!(install(&package, &current, &archive, "WISP123456", &unknown).is_err());
    }

    #[test]
    fn only_permission_errors_request_authorization_and_a_second_update_keeps_the_lock() {
        assert!(permission_denied(
            &anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                .context("stage")
        ));
        for kind in [
            std::io::ErrorKind::AlreadyExists,
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::StorageFull,
            std::io::ErrorKind::ReadOnlyFilesystem,
        ] {
            assert!(!permission_denied(&anyhow::Error::from(
                std::io::Error::from(kind)
            )));
        }
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("Wisp.app");
        let lock = DirectoryLock::acquire(&current).unwrap();
        assert!(DirectoryLock::acquire(&current).is_err());
        assert!(lock_path(&current).exists());
        assert!(stage(&current).is_err());
        assert!(lock_path(&current).exists());
        drop(lock);
        let (work, lock, elevated) = stage(&current).unwrap();
        assert!(!elevated);
        assert_eq!(work.path().parent().unwrap(), root.path());
        drop(work);
        drop(lock);
        assert!(!lock_path(&current).exists());
    }
}
