//! Whether the steps of one derivation ran in one environment.
//!
//! Each step that has an environment on record has it from the interpreter
//! itself: a Python or R session after every call, the Python and R that a Run
//! started when they ended. Here those reports are put side by side. Where two
//! steps of a chain ran in another interpreter, or with another version of a
//! package both name, the derivation says so.
//!
//! That is no gap. Every step may hold on record and the chain be closed: what
//! differs is told beside the level and never changes it. Whether it matters
//! is for the researcher to say, as with an input that changed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Differences that are named. The rest is counted.
const LISTED: usize = 30;
/// Steps that are named for one environment.
const STEPS: usize = 6;

/// What one interpreter said about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpreter {
    /// `python` or `r`.
    pub language: String,
    pub version: String,
    pub platform: String,
    /// By name in lower case: the name as it was reported, and the version.
    packages: BTreeMap<String, (String, String)>,
}

impl Interpreter {
    /// Reads a report as a session or a Run's interpreter left it. `None`
    /// when it names no version: then nothing is known that could be compared.
    pub fn from_report(report: &Value) -> Option<Self> {
        let text = |key: &str| report[key].as_str().unwrap_or_default().trim().to_owned();
        let language = text("language").to_lowercase();
        let version = text("version");
        if language.is_empty() || version.is_empty() {
            return None;
        }
        let mut packages = BTreeMap::new();
        for package in report["packages"].as_array().into_iter().flatten() {
            let (Some(name), Some(version)) =
                (package["name"].as_str(), package["version"].as_str())
            else {
                continue;
            };
            let (name, version) = (name.trim(), version.trim());
            if !name.is_empty() && !version.is_empty() {
                // The first one listed is the one that is loaded.
                packages
                    .entry(name.to_lowercase())
                    .or_insert_with(|| (name.to_owned(), version.to_owned()));
            }
        }
        Some(Self {
            language,
            version,
            platform: text("platform"),
            packages,
        })
    }

    /// The interpreters a Run's snapshot names: the Python and R that the job
    /// started, as they reported themselves. The settings of the context the
    /// Run was launched in are not among them, because nobody knows whether
    /// the command started that interpreter.
    pub fn of_run(snapshot: &str) -> Vec<Self> {
        let Ok(snapshot) = serde_json::from_str::<Value>(snapshot) else {
            return Vec::new();
        };
        let mut found: Vec<Self> = snapshot["interpreters"]["reports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Self::from_report)
            .collect();
        // A snapshot that is one report itself.
        if found.is_empty() && snapshot["packages"].is_array() {
            found.extend(Self::from_report(&snapshot));
        }
        found
    }

    /// Whether `other` can be the same environment: the same interpreter, and
    /// no package that both name in another version. A package only one of
    /// them names does not tell them apart. R names what is loaded, so a later
    /// call of one session names more, and a package that was installed
    /// between two steps was not there for the first to use.
    fn agrees_with(&self, other: &Self) -> bool {
        self.version == other.version
            && (self.platform.is_empty()
                || other.platform.is_empty()
                || self.platform == other.platform)
            && self.packages.iter().all(|(key, (_, version))| {
                other
                    .packages
                    .get(key)
                    .is_none_or(|(_, theirs)| theirs == version)
            })
    }

    fn take(&mut self, other: Self) {
        if self.platform.is_empty() {
            self.platform = other.platform;
        }
        for (key, package) in other.packages {
            self.packages.entry(key).or_insert(package);
        }
    }
}

/// One of the environments the steps of a chain ran in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainEnvironment {
    pub language: String,
    pub version: String,
    #[serde(default)]
    pub platform: String,
    /// What its steps made, from the paper's file backwards.
    pub steps: Vec<String>,
    /// Steps that are not named.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_steps: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentPart {
    /// The version of Python or R itself.
    Interpreter,
    Platform,
    Package,
}

impl EnvironmentPart {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            Self::Platform => "platform",
            Self::Package => "package",
        }
    }
}

/// One thing in which the environments of a language differ.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentDifference {
    pub language: String,
    pub part: EnvironmentPart,
    /// The package. Empty for the interpreter and the platform.
    #[serde(default)]
    pub name: String,
    /// One for each environment of the language, in their order. Empty where
    /// an environment does not name the package.
    pub values: Vec<String>,
}

/// The environments the steps of a chain ran in, where there is more than one
/// for a language, and what differs between them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentChanges {
    pub environments: Vec<ChainEnvironment>,
    /// The interpreter and the platform first, then the packages that the
    /// code of the steps names, then the others.
    pub differences: Vec<EnvironmentDifference>,
    /// Differences that are not listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: usize,
}

/// Whether `code` names `package` as a word, whatever the case.
fn names(code: &str, package: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(package).any(|(at, _)| {
        !code[..at].chars().next_back().is_some_and(word)
            && !code[at + package.len()..].chars().next().is_some_and(word)
    })
}

/// Puts the environments of the steps of one chain side by side.
///
/// `observed` holds, from the paper's file backwards, what a step made and an
/// interpreter that ran it. `code` is the code of those steps, which only
/// decides the order in which differing packages are listed. `None` when every
/// language ran in one environment as far as the records tell.
pub fn compare(
    observed: Vec<(String, Interpreter)>,
    code: &[String],
) -> Option<EnvironmentChanges> {
    // Per language, the environments that cannot be the same one, each with
    // the steps that ran in it.
    let mut groups: Vec<(Interpreter, Vec<String>)> = Vec::new();
    for (step, interpreter) in observed {
        let group = groups.iter_mut().find(|(known, _)| {
            known.language == interpreter.language && known.agrees_with(&interpreter)
        });
        match group {
            Some((known, steps)) => {
                known.take(interpreter);
                if !steps.contains(&step) {
                    steps.push(step);
                }
            }
            None => groups.push((interpreter, vec![step])),
        }
    }
    let mut languages: Vec<String> = Vec::new();
    for (interpreter, _) in &groups {
        let several = groups
            .iter()
            .filter(|(other, _)| other.language == interpreter.language)
            .count()
            > 1;
        if several && !languages.contains(&interpreter.language) {
            languages.push(interpreter.language.clone());
        }
    }
    if languages.is_empty() {
        return None;
    }
    languages.sort();
    let code = code.join("\n").to_lowercase();
    let mut environments = Vec::new();
    // Ordered by: the part, whether the code names it, the language, the name.
    let mut differences: Vec<((EnvironmentPart, bool, usize), EnvironmentDifference)> = Vec::new();
    for (order, language) in languages.iter().enumerate() {
        let of_language: Vec<&(Interpreter, Vec<String>)> = groups
            .iter()
            .filter(|(interpreter, _)| &interpreter.language == language)
            .collect();
        let differs = |values: &[String]| {
            let mut told = values.iter().filter(|value| !value.is_empty());
            told.next()
                .is_some_and(|first| told.any(|value| value != first))
        };
        let mut note = |part: EnvironmentPart, name: &str, key: &str, values: Vec<String>| {
            if differs(&values) {
                let named = part == EnvironmentPart::Package && names(&code, key);
                differences.push((
                    (part, !named, order),
                    EnvironmentDifference {
                        language: language.clone(),
                        part,
                        name: name.to_owned(),
                        values,
                    },
                ));
            }
        };
        note(
            EnvironmentPart::Interpreter,
            "",
            "",
            of_language
                .iter()
                .map(|(interpreter, _)| interpreter.version.clone())
                .collect(),
        );
        note(
            EnvironmentPart::Platform,
            "",
            "",
            of_language
                .iter()
                .map(|(interpreter, _)| interpreter.platform.clone())
                .collect(),
        );
        let mut packages: BTreeMap<&str, &str> = BTreeMap::new();
        for (interpreter, _) in &of_language {
            for (key, (name, _)) in &interpreter.packages {
                packages.entry(key).or_insert(name);
            }
        }
        for (key, name) in packages {
            note(
                EnvironmentPart::Package,
                name,
                key,
                of_language
                    .iter()
                    .map(|(interpreter, _)| {
                        interpreter
                            .packages
                            .get(key)
                            .map(|(_, version)| version.clone())
                            .unwrap_or_default()
                    })
                    .collect(),
            );
        }
        for (interpreter, steps) in of_language {
            environments.push(ChainEnvironment {
                language: language.clone(),
                version: interpreter.version.clone(),
                platform: interpreter.platform.clone(),
                steps: steps.iter().take(STEPS).cloned().collect(),
                more_steps: steps.len().saturating_sub(STEPS),
            });
        }
    }
    // A stable sort: within one rank the packages stay in the order of their
    // names.
    differences.sort_by_key(|(rank, _)| *rank);
    let more = differences.len().saturating_sub(LISTED);
    Some(EnvironmentChanges {
        environments,
        differences: differences
            .into_iter()
            .take(LISTED)
            .map(|(_, difference)| difference)
            .collect(),
        more,
    })
}

impl EnvironmentChanges {
    /// A difference in a few words, such as `python scanpy 1.9.3 / 1.10.1`.
    pub fn told(difference: &EnvironmentDifference) -> String {
        let values: Vec<&str> = difference
            .values
            .iter()
            .map(|value| if value.is_empty() { "-" } else { value })
            .collect();
        let subject = match difference.part {
            EnvironmentPart::Interpreter => difference.language.clone(),
            EnvironmentPart::Platform => format!("{} platform", difference.language),
            EnvironmentPart::Package => format!("{} {}", difference.language, difference.name),
        };
        format!("{subject} {}", values.join(" / "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn python(version: &str, packages: &[(&str, &str)]) -> Interpreter {
        reported("python", version, "linux-x86_64", packages)
    }

    fn reported(
        language: &str,
        version: &str,
        platform: &str,
        packages: &[(&str, &str)],
    ) -> Interpreter {
        Interpreter::from_report(&json!({
            "language": language,
            "version": version,
            "platform": platform,
            "packages": packages
                .iter()
                .map(|(name, version)| json!({ "name": name, "version": version }))
                .collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    fn told(changes: &EnvironmentChanges) -> Vec<String> {
        changes
            .differences
            .iter()
            .map(EnvironmentChanges::told)
            .collect()
    }

    #[test]
    fn a_report_without_a_version_is_nothing_to_compare() {
        assert!(Interpreter::from_report(&json!({ "language": "python" })).is_none());
        assert!(Interpreter::from_report(&json!({ "version": "3.12.2" })).is_none());
        assert!(Interpreter::from_report(&json!("python 3.12")).is_none());
        let found = Interpreter::from_report(&json!({
            "language": "Python", "version": " 3.12.2 ",
            "packages": [{ "name": "numpy", "version": "1.26.0" }, { "name": "broken" }, 7],
        }))
        .unwrap();
        assert_eq!(
            found,
            reported("python", "3.12.2", "", &[("numpy", "1.26.0")])
        );
    }

    #[test]
    fn a_run_names_what_its_interpreters_said_and_not_its_settings() {
        let report = json!({
            "language": "r", "version": "4.3.2", "platform": "x86_64-pc-linux-gnu",
            "packages": [{ "name": "Seurat", "version": "5.0.1" }],
        });
        let expected = reported("r", "4.3.2", "x86_64-pc-linux-gnu", &[("Seurat", "5.0.1")]);
        // The settings of the context name its own Python, whatever ran.
        let settings = json!({ "python_version": "Python 3.12.2", "context": { "kind": "local" } });
        assert_eq!(Interpreter::of_run(&settings.to_string()), []);
        let mut told = settings.clone();
        told["interpreters"] = json!({ "complete": false, "reports": [report.clone(), "noise"] });
        assert_eq!(Interpreter::of_run(&told.to_string()), [expected.clone()]);
        // An older snapshot is one report itself.
        assert_eq!(Interpreter::of_run(&report.to_string()), [expected]);
        assert_eq!(Interpreter::of_run("not json"), []);
    }

    #[test]
    fn one_environment_throughout_is_no_change() {
        let same = || python("3.11.6", &[("numpy", "1.26.0"), ("scanpy", "1.9.6")]);
        assert_eq!(
            compare(
                vec![
                    ("figures/a.png".into(), same()),
                    ("data/cells.h5ad".into(), same())
                ],
                &[],
            ),
            None
        );
        assert_eq!(compare(Vec::new(), &[]), None);
        assert_eq!(compare(vec![("figures/a.png".into(), same())], &[]), None);
        // Python and R side by side are two languages, not two environments.
        assert_eq!(
            compare(
                vec![
                    ("figures/a.png".into(), same()),
                    (
                        "data/de.csv".into(),
                        reported("r", "4.3.2", "", &[("numpy", "9")])
                    ),
                ],
                &[],
            ),
            None
        );
    }

    #[test]
    fn a_package_only_one_step_names_does_not_tell_two_environments_apart() {
        // R names what is loaded: a later call of the same session names more.
        let first = reported("r", "4.3.2", "x86_64-pc-linux-gnu", &[("Seurat", "5.0.1")]);
        let later = reported(
            "r",
            "4.3.2",
            "x86_64-pc-linux-gnu",
            &[("Seurat", "5.0.1"), ("ggplot2", "3.4.4")],
        );
        // A report that names no platform says nothing against one that does.
        let bare = reported("r", "4.3.2", "", &[("ggplot2", "3.4.4")]);
        assert_eq!(
            compare(
                vec![
                    ("figures/a.png".into(), later),
                    ("data/cells.rds".into(), first),
                    ("data/de.csv".into(), bare),
                ],
                &[],
            ),
            None
        );
    }

    #[test]
    fn another_version_of_a_package_both_name_is_a_change() {
        let changes = compare(
            vec![
                (
                    "figures/a.png".into(),
                    python(
                        "3.11.6",
                        &[
                            ("numpy", "1.26.0"),
                            ("scanpy", "1.10.1"),
                            ("Pillow", "10.1.0"),
                        ],
                    ),
                ),
                (
                    "data/cells.h5ad".into(),
                    python(
                        "3.11.6",
                        &[
                            ("numpy", "1.24.4"),
                            ("scanpy", "1.9.6"),
                            ("seaborn", "0.13.0"),
                        ],
                    ),
                ),
                // Made in the same call as the figure.
                (
                    "figures/a.pdf".into(),
                    python("3.11.6", &[("numpy", "1.26.0"), ("scanpy", "1.10.1")]),
                ),
            ],
            &["import scanpy as sc\nsc.read_h5ad('data/cells.h5ad')".into()],
        )
        .unwrap();
        assert_eq!(
            changes
                .environments
                .iter()
                .map(|environment| (environment.version.as_str(), environment.steps.clone()))
                .collect::<Vec<_>>(),
            [
                (
                    "3.11.6",
                    vec!["figures/a.png".to_owned(), "figures/a.pdf".to_owned()]
                ),
                ("3.11.6", vec!["data/cells.h5ad".to_owned()]),
            ]
        );
        // The package the code names comes first. Pillow and seaborn are each
        // named by one environment only.
        assert_eq!(
            told(&changes),
            [
                "python scanpy 1.10.1 / 1.9.6",
                "python numpy 1.26.0 / 1.24.4"
            ]
        );
        assert_eq!(changes.more, 0);
    }

    #[test]
    fn another_interpreter_or_platform_is_a_change_and_is_told_first() {
        let changes = compare(
            vec![
                (
                    "figures/a.png".into(),
                    reported(
                        "python",
                        "3.12.2",
                        "macosx-14.0-arm64",
                        &[("numpy", "2.0.0")],
                    ),
                ),
                (
                    "results/fit.csv".into(),
                    reported("python", "3.10.12", "linux-x86_64", &[("numpy", "1.26.0")]),
                ),
                ("figures/a.png".into(), reported("r", "4.3.2", "", &[])),
                ("data/de.csv".into(), reported("r", "4.4.1", "", &[])),
            ],
            &["import numpy".into()],
        )
        .unwrap();
        assert_eq!(
            told(&changes),
            [
                "python 3.12.2 / 3.10.12",
                "r 4.3.2 / 4.4.1",
                "python platform macosx-14.0-arm64 / linux-x86_64",
                "python numpy 2.0.0 / 1.26.0",
            ]
        );
        assert_eq!(changes.environments.len(), 4);
        assert_eq!(changes.environments[2].language, "r");
    }

    #[test]
    fn three_environments_keep_their_values_in_order() {
        let changes = compare(
            vec![
                (
                    "c.png".into(),
                    python("3.11.6", &[("numpy", "1.26.0"), ("pandas", "2.1.0")]),
                ),
                ("b.csv".into(), python("3.11.6", &[("numpy", "1.25.0")])),
                (
                    "a.csv".into(),
                    python("3.11.6", &[("numpy", "1.24.0"), ("pandas", "2.0.0")]),
                ),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(
            told(&changes),
            [
                "python numpy 1.26.0 / 1.25.0 / 1.24.0",
                "python pandas 2.1.0 / - / 2.0.0"
            ]
        );
    }

    #[test]
    fn many_differences_are_counted_and_many_steps_too() {
        let packages = |version: &str| -> Vec<(String, String)> {
            (0..LISTED + 5)
                .map(|at| (format!("package{at:02}"), version.to_owned()))
                .collect()
        };
        let interpreter = |version: &str| {
            let packages = packages(version);
            let packages: Vec<(&str, &str)> = packages
                .iter()
                .map(|(name, version)| (name.as_str(), version.as_str()))
                .collect();
            python("3.11.6", &packages)
        };
        let mut observed: Vec<(String, Interpreter)> = (0..STEPS + 2)
            .map(|at| (format!("step{at}.csv"), interpreter("1.0")))
            .collect();
        observed.push(("start.csv".into(), interpreter("2.0")));
        let changes = compare(observed, &["import package34".into()]).unwrap();
        assert_eq!(changes.differences.len(), LISTED);
        assert_eq!(changes.more, 5);
        assert_eq!(changes.differences[0].name, "package34");
        assert_eq!(changes.differences[1].name, "package00");
        assert_eq!(changes.environments[0].steps.len(), STEPS);
        assert_eq!(changes.environments[0].more_steps, 2);
        assert_eq!(changes.environments[1].more_steps, 0);
    }

    #[test]
    fn a_package_is_named_by_the_code_as_a_word_only() {
        assert!(names("import scanpy as sc", "scanpy"));
        assert!(names("library(seurat)", "seurat"));
        assert!(!names("import scanpy_utils", "scanpy"));
        assert!(!names("myscanpy.run()", "scanpy"));
    }
}
