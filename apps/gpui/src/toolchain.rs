//! Python, R and Node installed into the host's data folder: what can be
//! chosen, and how an install's progress and outcome read.
use wisp_dto::ToolchainStatus;

use crate::{
    i18n::{fill, tr},
    present::Tone,
};

/// The tools offered, by the host's id. uv can also be installed separately
/// when Python is already available.
pub const CHOICES: [&str; 4] = ["uv", "python", "r", "node"];

/// One status watcher at a time. Starting an installation invalidates an
/// in-flight idle read, which must not hide the new install or stop its poll.
#[derive(Default)]
pub struct Watch {
    generation: u64,
    active: bool,
    pub starting: bool,
}

impl Watch {
    pub fn begin(&mut self) -> Option<u64> {
        if self.active || self.starting {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.active = true;
        Some(self.generation)
    }

    pub fn accepts(&self, ticket: u64) -> bool {
        self.active && self.generation == ticket
    }

    pub fn finish(&mut self, ticket: u64, keep: bool) {
        if self.accepts(ticket) {
            self.active = keep;
        }
    }

    pub fn start_install(&mut self) -> bool {
        if self.starting {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.active = false;
        self.starting = true;
        true
    }
}

/// Detection is shared by Settings and onboarding. Late checks cannot replace
/// a newer result after a path edit or an installation.
#[derive(Default)]
pub struct Discovery {
    generation: u64,
    pub loading: bool,
    pub result: Option<Result<wisp_dto::LocalEnvironmentStatus, String>>,
}

impl Discovery {
    pub fn begin(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.loading = true;
        self.generation
    }

    pub fn finish(
        &mut self,
        ticket: u64,
        result: Result<wisp_dto::LocalEnvironmentStatus, String>,
    ) -> bool {
        if ticket != self.generation {
            return false;
        }
        self.loading = false;
        self.result = Some(result);
        true
    }

    pub fn ready(&self) -> bool {
        !self.loading && matches!(self.result, Some(Ok(_)))
    }

    pub fn missing(&self, tool: &str) -> bool {
        let Some(Ok(report)) = &self.result else {
            return false;
        };
        let key = match tool {
            "python" => "python_executable",
            "r" => "rscript_executable",
            "uv" => "uv_executable",
            "node" => "node_executable",
            _ => return false,
        };
        !self.loading && !report.paths.contains_key(key)
    }

    pub fn update_choices(&self, choices: &mut Vec<&'static str>, touched: bool) {
        if !self.ready() {
            return;
        }
        choices.retain(|tool| self.missing(tool));
        if !touched {
            *choices = ["python", "uv"]
                .into_iter()
                .find(|tool| self.missing(tool))
                .into_iter()
                .collect();
        }
    }

    pub fn line(&self) -> String {
        if self.loading || self.result.is_none() {
            return tr("Checking installed tools…").into();
        }
        match self.result.as_ref().unwrap() {
            Err(error) => crate::i18n::host(error),
            Ok(report) => {
                let names: Vec<_> = [
                    ("Python", "python_executable"),
                    ("R", "rscript_executable"),
                    ("uv", "uv_executable"),
                    ("Node.js", "node_executable"),
                    ("npm", "npm_executable"),
                    ("sci", "sci_executable"),
                    ("pixi", "pixi_executable"),
                    ("cua-driver", "cua_driver_executable"),
                ]
                .into_iter()
                .filter(|(_, key)| report.paths.contains_key(*key))
                .map(|(name, _)| name)
                .collect();
                if names.is_empty() {
                    tr("No local tools detected. Set a path or choose tools to install.").into()
                } else {
                    fill(tr("Available tools: {}"), &[&names.join(", ")])
                }
            }
        }
    }
}

pub fn tool_name(id: &str) -> &'static str {
    match id {
        "python" => tr("Python (with uv)"),
        "r" => "R",
        "node" => "Node.js",
        "uv" => "uv",
        _ => tr("Other tool"),
    }
}

/// Why the first-run guide offers Wisp's own Python, if it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PythonOffer {
    /// No Python was found on this computer.
    Missing,
    /// Only a Python Wisp did not install was found, such as the one that
    /// comes with Apple's developer tools: it often lacks the analysis
    /// packages, and installing into it can need administrator rights.
    SystemOnly,
}

/// What the guide offers for Python: nothing while either answer is still
/// coming, while an install runs, or once Wisp's own Python is there.
pub fn python_offer(
    discovery: &Discovery,
    status: Option<&ToolchainStatus>,
) -> Option<PythonOffer> {
    let status = status.filter(|status| !running(status))?;
    if !discovery.ready() || status.installed.iter().any(|tool| tool == "python") {
        return None;
    }
    Some(if discovery.missing("python") {
        PythonOffer::Missing
    } else {
        PythonOffer::SystemOnly
    })
}

pub fn running(status: &ToolchainStatus) -> bool {
    status.state == "running"
}

/// What is installed, in a line.
pub fn installed_line(status: &ToolchainStatus) -> String {
    if status.installed.is_empty() {
        return tr("Wisp has not installed tools of its own yet.").to_owned();
    }
    let names: Vec<&str> = status
        .installed
        .iter()
        .map(|id| match id.as_str() {
            "python" => "Python",
            "r" => "R",
            "node" => "Node.js",
            other => other,
        })
        .collect();
    fill(tr("Installed here: {}"), &[&names.join(", ")])
}

/// The step under way, in words.
fn step_name(label: &str) -> String {
    match label {
        "pixi" => tr("Getting pixi").to_owned(),
        "venv" => tr("Making Wisp's Python environment").to_owned(),
        "packages" => tr("Installing the usual analysis packages").to_owned(),
        "save" => tr("Saving where the tools are").to_owned(),
        other => match other.strip_prefix("install:") {
            Some(tool) => fill(tr("Installing {}"), &[&tool_name(tool)]),
            None => other.to_owned(),
        },
    }
}

/// Where a running install is: the step of how many.
pub fn progress_line(status: &ToolchainStatus) -> String {
    if status.step == 0 {
        return tr("Starting…").to_owned();
    }
    fill(
        tr("Step {} of {}: {}"),
        &[&status.step, &status.total, &step_name(&status.label)],
    )
}

/// How the last install ended, when one did.
pub fn outcome(status: &ToolchainStatus) -> Option<(String, Tone)> {
    match status.state.as_str() {
        "done" => Some((
            tr("Installed. Conversations and commands use these tools from now on.").to_owned(),
            Tone::Success,
        )),
        "cancelled" => Some((
            tr("Stopped. What finished stays installed; installing again goes on from there.")
                .to_owned(),
            Tone::Attention,
        )),
        "failed" => Some((
            status
                .error
                .as_deref()
                .map(crate::i18n::host)
                .unwrap_or_else(|| tr("The install stopped.").to_owned()),
            Tone::Danger,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_idle_read_cannot_hide_a_new_install_or_stop_its_watcher() {
        let mut watch = Watch::default();
        let idle = watch.begin().unwrap();
        assert!(watch.begin().is_none());
        assert!(watch.start_install());
        assert!(!watch.start_install());
        assert!(!watch.accepts(idle));
        assert!(watch.begin().is_none());
        watch.starting = false; // The start request resolved.
        let install = watch.begin().unwrap();
        watch.finish(idle, false);
        assert!(watch.accepts(install));
        watch.finish(install, true);
        assert!(watch.accepts(install));
        watch.finish(install, false);
        assert!(!watch.accepts(install));
        assert!(watch.begin().is_some());
    }

    #[test]
    fn discovery_offers_only_missing_tools_and_rejects_stale_checks() {
        let mut discovery = Discovery::default();
        assert!(!discovery.ready());
        assert!(!discovery.missing("python"));
        let old = discovery.begin();
        let newer = discovery.begin();
        assert!(!discovery.finish(old, Err("old failure".into())));
        assert!(discovery.loading);
        let report = wisp_dto::LocalEnvironmentStatus {
            paths: [
                ("python_executable".into(), "/python".into()),
                ("node_executable".into(), "/node".into()),
            ]
            .into(),
            warning: None,
        };
        assert!(discovery.finish(newer, Ok(report)));
        assert!(discovery.ready());
        assert!(!discovery.missing("python"));
        assert!(discovery.missing("uv"));
        assert!(!discovery.missing("unknown"));
        assert_eq!(discovery.line(), "Available tools: Python, Node.js");
        let mut choices = vec!["python", "node", "r"];
        discovery.update_choices(&mut choices, true);
        assert_eq!(choices, ["r"]); // A user's remaining choice is preserved.
        discovery.update_choices(&mut choices, false);
        assert_eq!(choices, ["uv"]); // Python is never reinstalled for missing uv.
        let next = discovery.begin();
        assert!(!discovery.missing("r"));
        assert_eq!(discovery.line(), "Checking installed tools…");
        assert!(discovery.finish(next, Err("detection failed".into())));
        assert!(!discovery.ready());
        assert!(!discovery.missing("python"));
        assert_eq!(discovery.line(), "detection failed");
        let empty = discovery.begin();
        discovery.finish(empty, Ok(Default::default()));
        discovery.update_choices(&mut choices, false);
        assert_eq!(choices, ["python"]);
        assert!(discovery.line().starts_with("No local tools detected."));
    }

    #[test]
    fn the_guide_offers_wisps_own_python_beside_one_it_did_not_install() {
        let found = |paths: &[&str]| {
            let mut discovery = Discovery::default();
            let ticket = discovery.begin();
            let report = wisp_dto::LocalEnvironmentStatus {
                paths: paths
                    .iter()
                    .map(|key| ((*key).to_owned(), format!("/{key}")))
                    .collect(),
                warning: None,
            };
            discovery.finish(ticket, Ok(report));
            discovery
        };
        let idle = status("idle");
        let system = found(&["python_executable", "uv_executable"]);
        assert_eq!(
            python_offer(&system, Some(&idle)),
            Some(PythonOffer::SystemOnly)
        );
        assert_eq!(
            python_offer(&found(&[]), Some(&idle)),
            Some(PythonOffer::Missing)
        );
        // Not before both answers, not during an install, not twice.
        assert_eq!(python_offer(&Discovery::default(), Some(&idle)), None);
        assert_eq!(python_offer(&system, None), None);
        assert_eq!(python_offer(&system, Some(&status("running"))), None);
        let mut done = status("done");
        done.installed = vec!["uv".into(), "python".into()];
        assert_eq!(python_offer(&system, Some(&done)), None);
        // Detected tools do not read as installed by Wisp.
        assert_eq!(
            installed_line(&idle),
            "Wisp has not installed tools of its own yet."
        );
    }

    fn status(state: &str) -> ToolchainStatus {
        ToolchainStatus {
            state: state.into(),
            ..Default::default()
        }
    }

    #[test]
    fn progress_names_the_step_in_words() {
        let mut running = status("running");
        assert_eq!(progress_line(&running), "Starting…");
        running.step = 2;
        running.total = 5;
        running.label = "install:python".into();
        assert_eq!(
            progress_line(&running),
            "Step 2 of 5: Installing Python (with uv)"
        );
        running.label = "venv".into();
        assert_eq!(
            progress_line(&running),
            "Step 2 of 5: Making Wisp's Python environment"
        );
    }

    #[test]
    fn what_is_installed_and_how_it_ended_read_plainly() {
        let mut idle = status("idle");
        assert_eq!(
            installed_line(&idle),
            "Wisp has not installed tools of its own yet."
        );
        assert!(outcome(&idle).is_none());
        idle.installed = vec!["uv".into(), "python".into(), "r".into()];
        assert_eq!(installed_line(&idle), "Installed here: uv, Python, R");
        let mut failed = status("failed");
        failed.error = Some("Choose at least one tool to install.".into());
        let (text, tone) = outcome(&failed).unwrap();
        assert_eq!(text, "Choose at least one tool to install.");
        assert_eq!(tone, Tone::Danger);
        assert_eq!(outcome(&status("done")).unwrap().1, Tone::Success);
        assert_eq!(outcome(&status("cancelled")).unwrap().1, Tone::Attention);
    }
}
