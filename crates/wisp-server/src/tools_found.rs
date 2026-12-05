//! Which of the command-line tools research work leans on are installed
//! here, by looking along the search path the app was started with.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Use the same non-executing discovery as the runtime, including common
/// user installs when a GUI inherited a shorter PATH. Managed installs are
/// fallback candidates (the existing Python virtualenv retains its priority).
pub(crate) fn discovered(data: &Path) -> BTreeMap<String, String> {
    use wisp_runtime::PythonEnv;
    let managed = crate::toolchain::Layout::new(data);
    let paths = [
        ("python_executable", PythonEnv::find_python(data)),
        (
            "rscript_executable",
            wisp_runtime::find_rscript().or_else(|| managed.find("Rscript")),
        ),
        (
            "uv_executable",
            PythonEnv::find_uv().or_else(|| managed.find("uv")),
        ),
        (
            "node_executable",
            PythonEnv::find_node().or_else(|| managed.find("node")),
        ),
        (
            "npm_executable",
            PythonEnv::find_npm().or_else(|| managed.find("npm")),
        ),
        (
            "sci_executable",
            PythonEnv::find_sci().or_else(|| managed.find("sci")),
        ),
        (
            "pixi_executable",
            PythonEnv::find_pixi().or_else(|| managed.find("pixi")),
        ),
        ("cua_driver_executable", PythonEnv::find_cua_driver()),
    ];
    paths
        .into_iter()
        .filter_map(|(key, path)| {
            path.filter(|path| path.is_file())
                .map(|path| (key.to_owned(), path.to_string_lossy().into_owned()))
        })
        .collect()
}

pub(crate) fn configured<'a>(config: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    let legacy = match key {
        "python_executable" => "python_path",
        "rscript_executable" => "rscript_path",
        _ => key,
    };
    [key, legacy].into_iter().find_map(|key| {
        config
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// A broken override stays missing; never claim a different interpreter is
/// ready. The resolver checks files/PATH only, and can be replaced by tests.
pub(crate) fn report(
    config: &serde_json::Value,
    discovered: &BTreeMap<String, String>,
    resolve: impl Fn(&str) -> Option<PathBuf>,
) -> wisp_dto::LocalEnvironmentStatus {
    wisp_dto::LocalEnvironmentStatus {
        paths: PATHS
            .iter()
            .filter_map(|(key, ..)| {
                let path = match configured(config, key) {
                    Some(value) => resolve(value)?.to_string_lossy().into_owned(),
                    None => discovered.get(*key)?.clone(),
                };
                Some(((*key).to_owned(), path))
            })
            .collect(),
        warning: None,
    }
}

/// The tools looked for, with what each is for.
pub(crate) const TOOLS: [(&str, &str); 8] = [
    ("python3", "Python"),
    ("Rscript", "R"),
    ("uv", "Python environments"),
    ("pixi", "Project environments"),
    ("conda", "Conda environments"),
    ("git", "Version control"),
    ("ssh", "Remote hosts"),
    ("node", "JavaScript"),
];

/// The executables the local environment names, as the WebView keeps them
/// on the `local` execution context: its key, what it is, and the program
/// looked for on the search path when no path is saved.
pub(crate) const PATHS: [(&str, &str, &str); 8] = [
    ("python_executable", "Python", "python3"),
    ("rscript_executable", "Rscript", "Rscript"),
    ("uv_executable", "uv", "uv"),
    ("node_executable", "Node.js", "node"),
    ("npm_executable", "npm", "npm"),
    ("sci_executable", "SCIMaster CLI (sci)", "sci"),
    ("pixi_executable", "pixi", "pixi"),
    ("cua_driver_executable", "Computer-use driver", "cua-driver"),
];

/// The first place along `path` where `name` is found, trying each of
/// `extensions` (one empty entry on systems that have none). `exists` says
/// whether a file is there, so this is tested without a file system.
pub(crate) fn find(
    name: &str,
    path: &[PathBuf],
    extensions: &[String],
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    path.iter()
        .flat_map(|folder| {
            extensions
                .iter()
                .map(move |extension| folder.join(format!("{name}{extension}")))
        })
        .find(|candidate| exists(candidate))
}

/// What this computer's own search path and extensions are.
pub(crate) fn search_path() -> (Vec<PathBuf>, Vec<String>) {
    let path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let extensions = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .filter(|extension| !extension.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        vec![String::new()]
    };
    (path, extensions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovered_paths_respect_overrides_aliases_and_broken_configuration() {
        let found = BTreeMap::from([
            ("python_executable".into(), "/found/python".into()),
            ("rscript_executable".into(), "/found/Rscript".into()),
            ("node_executable".into(), "/found/node".into()),
            ("uv_executable".into(), "/found/uv".into()),
        ]);
        let config = serde_json::json!({
            "python_executable":" /chosen/python ", "python_path":"/legacy/python",
            "rscript_path":"/legacy/Rscript", "node_executable":"/removed/node",
        });
        let report = report(&config, &found, |path| match path {
            "/chosen/python" | "/legacy/Rscript" => Some(path.into()),
            "/removed/node" => None,
            unexpected => panic!("unexpected resolution: {unexpected}"),
        });
        assert_eq!(report.paths["python_executable"], "/chosen/python");
        assert_eq!(report.paths["rscript_executable"], "/legacy/Rscript");
        assert_eq!(report.paths["uv_executable"], "/found/uv");
        assert!(!report.paths.contains_key("node_executable"));
        assert_eq!(
            configured(
                &serde_json::json!({"python_executable":" ", "python_path":"old"}),
                "python_executable"
            ),
            Some("old")
        );
    }

    #[test]
    fn a_tool_is_found_in_the_first_folder_that_has_it() {
        let path = [PathBuf::from("/opt/a"), PathBuf::from("/usr/bin")];
        let plain = [String::new()];
        let here = |wanted: &'static [&'static str]| {
            move |candidate: &Path| wanted.iter().any(|w| candidate == Path::new(w))
        };
        assert_eq!(
            find("git", &path, &plain, here(&["/usr/bin/git"])),
            Some(PathBuf::from("/usr/bin/git"))
        );
        // The search path's order decides between two installs.
        assert_eq!(
            find("git", &path, &plain, here(&["/usr/bin/git", "/opt/a/git"])),
            Some(PathBuf::from("/opt/a/git"))
        );
        assert_eq!(find("pixi", &path, &plain, here(&["/usr/bin/git"])), None);
        assert_eq!(find("git", &[], &plain, here(&["/usr/bin/git"])), None);
        // Where programs carry an extension, each is tried in turn.
        let windows = [".EXE".to_string(), ".CMD".to_string()];
        assert_eq!(
            find("uv", &path, &windows, here(&["/usr/bin/uv.CMD"])),
            Some(PathBuf::from("/usr/bin/uv.CMD"))
        );
        // Every tool that is looked for says what it is for.
        assert!(TOOLS
            .iter()
            .all(|(name, what)| !name.is_empty() && !what.is_empty()));
    }
}
