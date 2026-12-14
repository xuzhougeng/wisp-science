//! Starting the user's own Chromium-family browser: with its normal profile on
//! a new tab, so the unpacked Wisp extension can reconnect (**Open browser
//! automatically**), or on its extension-manager page (the update banner's
//! **Open extension page**). Which browser is the user's choice
//! ([`BrowserTarget`]), the system default unless they picked one. Never a
//! temporary automation profile, and never from a test: the bridges take a
//! launcher they can replace.

use std::path::{Path, PathBuf};
use std::process::Stdio;

/// A program and its arguments, before the page to open is added.
pub type LaunchPlan = (PathBuf, Vec<String>);

/// The browsers Wisp finds by itself. Any other Chromium build is started by
/// its path ([`BrowserTarget::Custom`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Chrome,
    Edge,
    Chromium,
    Brave,
}

impl Browser {
    pub const ALL: [Self; 4] = [Self::Chrome, Self::Edge, Self::Chromium, Self::Brave];

    /// The value kept in the settings table.
    pub fn id(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Chromium => "chromium",
            Self::Brave => "brave",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Chrome => "Google Chrome",
            Self::Edge => "Microsoft Edge",
            Self::Chromium => "Chromium",
            Self::Brave => "Brave",
        }
    }

    /// The browser a lower-cased program, app or desktop-entry name is.
    fn from_name(name: &str) -> Option<Self> {
        if name.contains("edge") {
            Some(Self::Edge)
        } else if name.contains("brave") {
            Some(Self::Brave)
        } else if name.contains("chromium") {
            Some(Self::Chromium)
        } else if name.contains("chrome") {
            Some(Self::Chrome)
        } else {
            None
        }
    }
}

/// Which browser Wisp starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BrowserTarget {
    /// The system's default browser. The extension needs a Chromium-family
    /// one, so with any other default the first installed one is started.
    #[default]
    System,
    Named(Browser),
    /// A browser executable, or on macOS an `.app` bundle.
    Custom(PathBuf),
}

impl BrowserTarget {
    /// A stored setting. Anything unreadable counts as the system default.
    pub fn parse(raw: Option<&str>) -> Self {
        raw.and_then(|raw| Self::from_setting(raw).ok())
            .unwrap_or_default()
    }

    /// `system`, a browser's id, or the absolute path of an executable.
    pub fn from_setting(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() || raw == "system" {
            return Ok(Self::System);
        }
        if let Some(browser) = Browser::ALL.into_iter().find(|browser| browser.id() == raw) {
            return Ok(Self::Named(browser));
        }
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            Ok(Self::Custom(path))
        } else {
            Err(format!("not a known browser or an absolute path: {raw}"))
        }
    }

    pub fn as_setting(&self) -> String {
        match self {
            Self::System => "system".into(),
            Self::Named(browser) => browser.id().into(),
            Self::Custom(path) => path.display().to_string(),
        }
    }

    /// Whether the program a custom target names can be started. The others
    /// are looked up when they are needed.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::Custom(path) => {
                let (program, args) = custom_launch_plan(path);
                if launch_plan_available(&program, &args) {
                    Ok(())
                } else {
                    Err(format!("no browser program at {}", path.display()))
                }
            }
            Self::System | Self::Named(_) => Ok(()),
        }
    }
}

/// Start the user's browser so the unpacked Wisp extension can reconnect.
/// Opens `url`, else the new-tab page.
pub fn spawn_user_browser(target: &BrowserTarget, url: Option<&str>) -> Result<(), String> {
    let (program, args) = launch_plan(target, browser_launch_candidates())?;
    let mut args = shared_browser_launch_args(&program, args);
    if let Some(url) = url {
        *args
            .last_mut()
            .expect("shared launch always includes a URL") = url.into();
    }
    spawn_browser_with_url(&program, &args)
}

/// The arguments that open the browser's new-tab page in its normal profile.
pub fn shared_browser_launch_args(program: &Path, mut args: Vec<String>) -> Vec<String> {
    let url = format!(
        "{}/",
        extensions_page_url(program, &args).replace("extensions", "newtab")
    );
    if program.ends_with("open") {
        args.push("--args".into());
    }
    args.push(url);
    args
}

fn launch_plan(target: &BrowserTarget, candidates: Vec<LaunchPlan>) -> Result<LaunchPlan, String> {
    choose_launch_plan(
        target,
        system_default_plan,
        candidates,
        |(program, args)| launch_plan_available(program, args),
    )
}

/// The plan that starts `target`. A browser the user named is never swapped
/// for another: the extension, and their logins, are in that one.
fn choose_launch_plan(
    target: &BrowserTarget,
    system_default: impl FnOnce() -> Option<LaunchPlan>,
    candidates: Vec<LaunchPlan>,
    available: impl Fn(&LaunchPlan) -> bool,
) -> Result<LaunchPlan, String> {
    match target {
        BrowserTarget::System => system_default()
            .filter(|plan| plan_browser(plan).is_some() && available(plan))
            .or_else(|| candidates.into_iter().find(|plan| available(plan)))
            .ok_or_else(|| "no Chrome, Chromium, Edge, or Brave browser was found".into()),
        BrowserTarget::Named(browser) => candidates
            .into_iter()
            .find(|plan| plan_browser(plan) == Some(*browser) && available(plan))
            .ok_or_else(|| {
                format!(
                    "{} was not found; choose another browser in Settings > Browser",
                    browser.label()
                )
            }),
        BrowserTarget::Custom(path) => {
            let plan = custom_launch_plan(path);
            if available(&plan) {
                Ok(plan)
            } else {
                Err(format!(
                    "no browser program at {}; choose another browser in Settings > Browser",
                    path.display()
                ))
            }
        }
    }
}

/// The browsers found on this computer, in the order they are tried.
pub fn installed_browsers() -> Vec<Browser> {
    let mut found = Vec::new();
    for plan in executable_candidates() {
        if let Some(browser) = plan_browser(&plan) {
            if !found.contains(&browser) && launch_plan_available(&plan.0, &plan.1) {
                found.push(browser);
            }
        }
    }
    found
}

/// The system's default browser, when it is one the extension works in.
pub fn system_default_browser() -> Option<Browser> {
    system_default_plan().and_then(|plan| plan_browser(&plan))
}

fn custom_launch_plan(path: &Path) -> LaunchPlan {
    if cfg!(target_os = "macos") && path.extension().is_some_and(|ext| ext == "app") {
        app_launch_plan(&path.display().to_string())
    } else {
        (path.to_path_buf(), Vec::new())
    }
}

/// macOS: start an app by name or bundle path.
fn app_launch_plan(app: &str) -> LaunchPlan {
    (
        PathBuf::from("/usr/bin/open"),
        vec!["-a".into(), app.into()],
    )
}

/// How the program registered for `https` links is started.
#[cfg(windows)]
fn system_default_plan() -> Option<LaunchPlan> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Shell::{
        AssocQueryStringW, ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE,
    };

    let scheme: Vec<u16> = "https\0".encode_utf16().collect();
    let mut path = vec![0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: `scheme` is NUL-terminated and `len` is the capacity of `path`
    // in characters, as the call requires.
    let status = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            scheme.as_ptr(),
            std::ptr::null(),
            path.as_mut_ptr(),
            &mut len,
        )
    };
    if status != 0 {
        return None;
    }
    let end = path.iter().position(|unit| *unit == 0)?;
    let program = PathBuf::from(std::ffi::OsString::from_wide(&path[..end]));
    program.is_absolute().then(|| (program, Vec::new()))
}

/// How the app registered for `https` links is started.
#[cfg(target_os = "macos")]
fn system_default_plan() -> Option<LaunchPlan> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    let link = NSURL::URLWithString(&NSString::from_str("https://example.com/"))?;
    let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&link)?;
    Some(app_launch_plan(&app.path()?.to_string()))
}

/// The installed program of the browser whose desktop entry is the default.
#[cfg(not(any(windows, target_os = "macos")))]
fn system_default_plan() -> Option<LaunchPlan> {
    let output = std::process::Command::new("xdg-settings")
        .args(["get", "default-web-browser"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let entry = String::from_utf8_lossy(&output.stdout).to_lowercase();
    let browser = Browser::from_name(entry.trim())?;
    executable_candidates()
        .into_iter()
        .find(|plan| plan_browser(plan) == Some(browser) && launch_plan_available(&plan.0, &plan.1))
}

/// The candidates that name a browser's own executable. The `cmd /C start`
/// fallback is not one: it cannot carry the `*://extensions` URL.
fn executable_candidates() -> Vec<LaunchPlan> {
    browser_launch_candidates()
        .into_iter()
        .filter(|(program, _)| !is_cmd(program))
        .collect()
}

fn is_cmd(program: &Path) -> bool {
    program.file_name().and_then(|name| name.to_str()) == Some("cmd")
}

/// Opens the user's browser on its extension-manager page. Whether one was
/// started.
pub fn open_extension_page(target: &BrowserTarget) -> bool {
    launch_plan(target, executable_candidates())
        .and_then(|(program, args)| {
            let args = extension_page_launch_args(&program, args);
            spawn_browser_with_url(&program, &args)
        })
        .map_err(|error| {
            tracing::warn!(target: "wisp", "extension page launch failed: {error}");
        })
        .is_ok()
}

/// `open -a App` needs `--args` before `chrome://…`; Chromium executables take
/// the URL as a trailing argument.
pub fn extension_page_launch_args(program: &Path, mut args: Vec<String>) -> Vec<String> {
    let url = extensions_page_url(program, &args);
    if program.ends_with("open") {
        args.push("--args".into());
    }
    args.push(url.to_string());
    args
}

/// Each Chromium fork only understands its own `*://extensions` scheme.
pub fn extensions_page_url(program: &Path, args: &[String]) -> &'static str {
    match Browser::from_name(&program_name(program, args)) {
        Some(Browser::Edge) => "edge://extensions",
        Some(Browser::Brave) => "brave://extensions",
        _ => "chrome://extensions",
    }
}

/// The lower-cased name that tells which browser a plan starts.
fn program_name(program: &Path, args: &[String]) -> String {
    let named = if program.ends_with("open") {
        // macOS `open -a "<App Name>"`: the browser identity sits in the args.
        args.get(1).map(Path::new)
    } else if is_cmd(program) {
        args.last().map(Path::new)
    } else {
        Some(program)
    };
    named
        .and_then(Path::file_stem)
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

fn plan_browser((program, args): &LaunchPlan) -> Option<Browser> {
    let browser = Browser::from_name(&program_name(program, args))?;
    // Chromium's Windows build is a `chrome.exe` too, under its own folder.
    let in_chromium = || {
        program
            .components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case("chromium"))
    };
    if browser == Browser::Chrome && in_chromium() {
        return Some(Browser::Chromium);
    }
    Some(browser)
}

/// Start `program` detached, with caller-chosen args.
pub fn spawn_browser_with_url(program: &Path, args: &[String]) -> Result<(), String> {
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x00000008 | 0x00000200);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("failed to start {}: {error}", program.display()))
}

/// OS-specific launch plans. The first available program is used at runtime.
pub fn browser_launch_candidates() -> Vec<LaunchPlan> {
    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        for root in [
            std::env::var_os("LOCALAPPDATA"),
            std::env::var_os("PROGRAMFILES"),
            std::env::var_os("PROGRAMFILES(X86)"),
        ]
        .into_iter()
        .flatten()
        {
            let root = PathBuf::from(root);
            candidates.push((
                root.join("Google/Chrome/Application/chrome.exe"),
                Vec::new(),
            ));
            candidates.push((
                root.join("Microsoft/Edge/Application/msedge.exe"),
                Vec::new(),
            ));
            candidates.push((
                root.join("BraveSoftware/Brave-Browser/Application/brave.exe"),
                Vec::new(),
            ));
            candidates.push((root.join("Chromium/Application/chrome.exe"), Vec::new()));
        }
        candidates.push((
            PathBuf::from("cmd"),
            vec!["/C".into(), "start".into(), String::new(), "chrome".into()],
        ));
        candidates
    }
    #[cfg(target_os = "macos")]
    {
        [
            "Google Chrome",
            "Microsoft Edge",
            "Chromium",
            "Brave Browser",
        ]
        .into_iter()
        .map(app_launch_plan)
        .collect()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        [
            "google-chrome-stable",
            "google-chrome",
            "chromium-browser",
            "chromium",
            "microsoft-edge-stable",
            "microsoft-edge",
            "brave-browser",
        ]
        .into_iter()
        .map(|name| (PathBuf::from(name), Vec::new()))
        .collect()
    }
}

pub fn launch_plan_available(
    program: &Path,
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] args: &[String],
) -> bool {
    #[cfg(target_os = "macos")]
    {
        if program.ends_with("open") && args.first().map(String::as_str) == Some("-a") {
            // Joining a bundle's absolute path keeps that path.
            return args.get(1).is_some_and(|app| {
                Path::new("/Applications")
                    .join(format!("{}.app", app.trim_end_matches(".app")))
                    .is_dir()
            });
        }
    }
    if program.components().count() > 1 {
        return program.is_file();
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
            || cfg!(windows) && dir.join(format!("{}.exe", program.display())).is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_page_url_matches_the_browser_scheme() {
        // Windows/Linux executables identify the browser by file stem.
        assert_eq!(
            extensions_page_url(Path::new("chrome"), &[]),
            "chrome://extensions"
        );
        assert_eq!(
            extensions_page_url(Path::new("chromium"), &[]),
            "chrome://extensions"
        );
        assert_eq!(
            extensions_page_url(Path::new("msedge"), &[]),
            "edge://extensions"
        );
        assert_eq!(
            extensions_page_url(Path::new("microsoft-edge-stable"), &[]),
            "edge://extensions"
        );
        assert_eq!(
            extensions_page_url(Path::new("brave"), &[]),
            "brave://extensions"
        );
        // macOS goes through `open -a "<App Name>"`, so the identity is an arg.
        let open = Path::new("/usr/bin/open");
        assert_eq!(
            extensions_page_url(open, &["-a".into(), "Google Chrome".into()]),
            "chrome://extensions"
        );
        assert_eq!(
            extensions_page_url(open, &["-a".into(), "Microsoft Edge".into()]),
            "edge://extensions"
        );
        assert_eq!(
            extensions_page_url(open, &["-a".into(), "Brave Browser".into()]),
            "brave://extensions"
        );
        assert_eq!(
            extension_page_launch_args(open, vec!["-a".into(), "Google Chrome".into()]),
            vec![
                "-a".to_string(),
                "Google Chrome".into(),
                "--args".into(),
                "chrome://extensions".into(),
            ]
        );
        assert_eq!(
            extension_page_launch_args(Path::new("msedge"), Vec::new()),
            vec!["edge://extensions".to_string()]
        );
    }

    #[test]
    fn shared_launch_uses_normal_profile_and_new_tab_on_each_platform() {
        for (program, args, expected) in [
            ("chrome.exe", vec![], vec!["chrome://newtab/"]),
            ("msedge.exe", vec![], vec!["edge://newtab/"]),
            (
                "/usr/bin/open",
                vec!["-a", "Google Chrome"],
                vec!["-a", "Google Chrome", "--args", "chrome://newtab/"],
            ),
        ] {
            let actual = shared_browser_launch_args(
                Path::new(program),
                args.into_iter().map(String::from).collect(),
            );
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn launch_candidates_name_a_real_chrome_family_browser() {
        let candidates = browser_launch_candidates();
        assert!(!candidates.is_empty());
        let rendered: Vec<String> = candidates
            .iter()
            .map(|(program, args)| format!("{} {}", program.display(), args.join(" ")))
            .collect();
        let blob = rendered.join("\n").to_lowercase();
        assert!(
            blob.contains("chrome") || blob.contains("chromium") || blob.contains("msedge"),
            "expected a Chrome-family launch plan, got {blob}"
        );
        #[cfg(windows)]
        assert!(blob.contains("chrome.exe") || blob.contains("start"));
        #[cfg(target_os = "macos")]
        assert!(blob.contains("open") && blob.contains("google chrome"));
    }

    fn plan(program: &str) -> LaunchPlan {
        (PathBuf::from(program), Vec::new())
    }

    fn installed() -> Vec<LaunchPlan> {
        vec![
            plan("/pf/Google/Chrome/Application/chrome.exe"),
            plan("/pf/Microsoft/Edge/Application/msedge.exe"),
        ]
    }

    #[test]
    fn the_system_default_browser_is_started_before_the_first_one_found() {
        // #1819: Windows, Edge is the default, Chrome is installed as well.
        let edge = plan("/elsewhere/Edge/msedge.exe");
        assert_eq!(
            choose_launch_plan(
                &BrowserTarget::System,
                || Some(edge.clone()),
                installed(),
                |_| true
            ),
            Ok(edge.clone())
        );
        // No default, one the extension cannot run in, or one that is gone:
        // the first browser found, as before.
        for (default, gone) in [
            (None, false),
            (Some(plan("/pf/Mozilla Firefox/firefox.exe")), false),
            (Some(edge.clone()), true),
        ] {
            assert_eq!(
                choose_launch_plan(
                    &BrowserTarget::System,
                    || default,
                    installed(),
                    |candidate| !(gone && *candidate == edge)
                ),
                Ok(installed().remove(0))
            );
        }
        assert!(choose_launch_plan(&BrowserTarget::System, || None, vec![], |_| true).is_err());
    }

    #[test]
    fn a_chosen_browser_is_never_swapped_for_another() {
        let system = || -> Option<LaunchPlan> { panic!("the choice decides alone") };
        assert_eq!(
            choose_launch_plan(
                &BrowserTarget::Named(Browser::Edge),
                system,
                installed(),
                |_| true
            ),
            Ok(installed().remove(1))
        );
        let missing = choose_launch_plan(
            &BrowserTarget::Named(Browser::Brave),
            system,
            installed(),
            |_| true,
        );
        assert!(missing.unwrap_err().contains("Brave was not found"));
        let custom = BrowserTarget::Custom("/opt/vivaldi/vivaldi".into());
        assert_eq!(
            choose_launch_plan(&custom, system, installed(), |_| true),
            Ok(plan("/opt/vivaldi/vivaldi"))
        );
        assert!(choose_launch_plan(&custom, system, installed(), |_| false).is_err());
    }

    #[test]
    fn the_target_setting_round_trips_and_defaults_to_the_system_browser() {
        assert_eq!(BrowserTarget::parse(None), BrowserTarget::System);
        assert_eq!(BrowserTarget::parse(Some(" ")), BrowserTarget::System);
        assert_eq!(
            BrowserTarget::parse(Some("netscape")),
            BrowserTarget::System
        );
        assert!(BrowserTarget::from_setting("netscape").is_err());
        let program = std::env::temp_dir().join("wisp-no-such-browser");
        for target in [
            BrowserTarget::System,
            BrowserTarget::Named(Browser::Chrome),
            BrowserTarget::Named(Browser::Edge),
            BrowserTarget::Named(Browser::Chromium),
            BrowserTarget::Named(Browser::Brave),
            BrowserTarget::Custom(program.clone()),
        ] {
            assert_eq!(BrowserTarget::parse(Some(&target.as_setting())), target);
        }
        assert!(BrowserTarget::Custom(program).check().is_err());
        assert!(BrowserTarget::Named(Browser::Brave).check().is_ok());
    }

    #[test]
    fn plans_name_their_browser() {
        for (program, args, expected) in [
            (
                "/pf/Google/Chrome/Application/chrome.exe",
                vec![],
                Some(Browser::Chrome),
            ),
            (
                "/pf/Chromium/Application/chrome.exe",
                vec![],
                Some(Browser::Chromium),
            ),
            (
                "/pf/Microsoft/Edge/Application/msedge.exe",
                vec![],
                Some(Browser::Edge),
            ),
            ("brave-browser", vec![], Some(Browser::Brave)),
            (
                "cmd",
                vec!["/C", "start", "", "chrome"],
                Some(Browser::Chrome),
            ),
            (
                "/usr/bin/open",
                vec!["-a", "/Applications/Microsoft Edge.app"],
                Some(Browser::Edge),
            ),
            (
                "/usr/bin/open",
                vec!["-a", "/Applications/Safari.app"],
                None,
            ),
            ("/pf/Mozilla Firefox/firefox.exe", vec![], None),
        ] {
            let args = args.into_iter().map(String::from).collect();
            assert_eq!(plan_browser(&(program.into(), args)), expected, "{program}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_picked_app_bundle_is_opened_rather_than_executed() {
        assert_eq!(
            custom_launch_plan(Path::new("/Users/me/Apps/Microsoft Edge.app")),
            app_launch_plan("/Users/me/Apps/Microsoft Edge.app")
        );
        let temp = std::env::temp_dir().join(format!("wisp-{}", uuid::Uuid::new_v4()));
        let app = temp.join("Vivaldi.app");
        std::fs::create_dir_all(&app).unwrap();
        assert!(BrowserTarget::Custom(app.clone()).check().is_ok());
        std::fs::remove_dir_all(&temp).unwrap();
        assert!(BrowserTarget::Custom(app).check().is_err());
    }
}
