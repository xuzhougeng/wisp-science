//! How a figure or table of the paper was derived, checked against what the
//! project recorded.
//!
//! The rule is a proof assistant's: whoever states a derivation does not
//! grade it. The assistant says what each step does and where the starting
//! data came from. What the project recorded decides whether a step holds,
//! and a step nothing backs is listed as a gap instead of being passed over.
//! The level is computed here and nowhere else.
//!
//! A derivation is kept with its figure or table, in the item's metadata, so
//! a new version of the paper starts with it and a finalized one keeps it.

use std::collections::VecDeque;
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wisp_store::publication_lineage::{environment_captured, recorded_execution};
use wisp_store::{
    logical_artifact_id, same_workspace_path, workspace_path_of, ArtifactCaptureTiming,
    ArtifactVersionContext, EvidenceBinding, EvidenceSelectionState, EvidenceSourceKind, ExecLog,
    ExternalResource, LastWriter, PublicationItem, PublicationItemKind, PublicationRevisionState,
    Store,
};

use crate::execution_outputs::hash_file;
use crate::paper_environments::{self, EnvironmentChanges, Interpreter};
use crate::paper_export::is_code;

/// Where an item's metadata keeps its derivation.
pub const METADATA_KEY: &str = "derivation";
const SCHEMA: u32 = 1;
/// Steps followed back from one figure before the chain is cut.
const STEP_LIMIT: usize = 40;
const STEP_NOTES: usize = 40;
const ORIGINS: usize = 60;
const OPEN_POINTS: usize = 20;
const READS: usize = 30;
const PATH_LIMIT: usize = 500;
const TEXT_LIMIT: usize = 1_000;
/// A larger starting file is named without a checksum.
const PIN_LIMIT: u64 = 64 * 1024 * 1024;
/// A larger script is not searched for the files it names.
const SCRIPT_LIMIT: u64 = 2 * 1024 * 1024;
/// An execution is recorded a little after it finished, so a file it made
/// can be registered before it.
const RECORDING_DELAY_SECS: i64 = 180;

/// How far the records carry a figure or table back to its starting data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Nothing on record made the file and no step was stated.
    None,
    /// Steps exist, but the one that made the paper's file is not verified.
    Stated,
    /// The code that made exactly this content is on record; the chain
    /// behind it has gaps.
    LastStep,
    /// Every step back to declared starting data holds on record.
    Closed,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Stated => "stated",
            Self::LastStep => "last_step",
            Self::Closed => "closed",
        }
    }

    fn meaning(self) -> &'static str {
        match self {
            Self::None => "Nothing on record made this file, and no step was stated.",
            Self::Stated => {
                "Steps are stated or matched by path and time, but the step that made the \
                 paper's file is not verified by its content."
            }
            Self::LastStep => {
                "The code that made exactly this content is on record. The chain behind it \
                 has the gaps listed."
            }
            Self::Closed => {
                "Every step back to the declared starting points holds on record. It rests \
                 on those starting points being what they are said to be."
            }
        }
    }
}

/// What backs a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// The record names the code and holds the checksum of what it left.
    Verified,
    /// A record was matched by path and time; what it left was not kept.
    Recorded,
    /// Stated by the assistant; nothing on record made the file.
    Asserted,
    /// The session named this call for an object in its memory. There is no
    /// file whose content could be compared.
    Session,
}

impl Proof {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Recorded => "recorded",
            Self::Asserted => "asserted",
            Self::Session => "session",
        }
    }
}

/// One step: the file it made, and how.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub produces: String,
    pub proof: Proof,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The conversation and cell, or the run, as they are called.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_by: Option<String>,
    /// What the step does, in the assistant's words.
    #[serde(default)]
    pub does: String,
    #[serde(default)]
    pub reads: Vec<String>,
    /// The names it took from the memory of its session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<String>,
    /// What it made is an object in a session's memory, named in `produces`,
    /// and no file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memory: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PremiseKind {
    /// Data that entered the project from outside, as the assistant declared.
    Data,
    /// A script of the project a step ran.
    Code,
    /// A registered external resource a run read.
    External,
    /// A file whose step reads no data, as the assistant declared.
    NoInput,
}

impl PremiseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::Code => "code",
            Self::External => "external",
            Self::NoInput => "no_input",
        }
    }
}

/// What the derivation starts from and does not explain further.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Premise {
    pub path: String,
    pub kind: PremiseKind,
    /// Where it came from, in the assistant's words.
    #[serde(default)]
    pub what: String,
    /// Its content when it was declared, when that could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub declared_at: i64,
    /// When the researcher confirmed it on the paper's page. Nobody else can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapCode {
    NoFile,
    StepMissing,
    ChangedAfterCode,
    StepAsserted,
    ContentNotKept,
    InputUnexplained,
    InputsUnrecorded,
    MemoryUnrecorded,
    ScriptInputsUnknown,
    ReadUnconfirmed,
    CodeMissing,
    EnvironmentMissing,
    PremiseChanged,
    PremiseMissing,
    TraceCut,
    /// Something the assistant is unsure of. Its subject is the text.
    OpenPoint,
}

impl GapCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoFile => "no_file",
            Self::StepMissing => "step_missing",
            Self::ChangedAfterCode => "changed_after_code",
            Self::StepAsserted => "step_asserted",
            Self::ContentNotKept => "content_not_kept",
            Self::InputUnexplained => "input_unexplained",
            Self::InputsUnrecorded => "inputs_unrecorded",
            Self::MemoryUnrecorded => "memory_unrecorded",
            Self::ScriptInputsUnknown => "script_inputs_unknown",
            Self::ReadUnconfirmed => "read_unconfirmed",
            Self::CodeMissing => "code_missing",
            Self::EnvironmentMissing => "environment_missing",
            Self::PremiseChanged => "premise_changed",
            Self::PremiseMissing => "premise_missing",
            Self::TraceCut => "trace_cut",
            Self::OpenPoint => "open_point",
        }
    }

    fn meaning(self) -> &'static str {
        match self {
            Self::NoFile => "The item has no file yet, so there is nothing to derive.",
            Self::StepMissing => "Nothing on record made this file, and no step was stated for it.",
            Self::ChangedAfterCode => {
                "Recorded code wrote this path but left other content: the file was changed \
                 afterwards outside recorded code."
            }
            Self::StepAsserted => "This step is only stated; nothing on record made the file.",
            Self::ContentNotKept => {
                "The record was matched by path and time. What that code left was not kept, \
                 so it is not certain it made this content."
            }
            Self::InputUnexplained => {
                "A step read this file, nothing on record made it, and it is not declared \
                 as starting data."
            }
            Self::InputsUnrecorded => {
                "The step that made this file has no input on record. State in `reads` what \
                 its code names, such as a file outside the project. If it used data an \
                 earlier call had loaded, make the result again in one call that reads the \
                 data from its file. An older record does not tell when the step rewrote \
                 the file it read: run it again from the original file. Only if it reads no \
                 data at all, say in `no_inputs` where the content comes from."
            }
            Self::MemoryUnrecorded => {
                "A step took this object from the memory of its session, and not every \
                 call that made it or had it in hand since is on record: one of them \
                 ran before Wisp kept this, left no record, or there were more than are \
                 named. In R this is also said of a call whose code can bind or read a \
                 name without spelling it out (`assign`, `get`, `eval`, `<<-`, `load`, a \
                 `source` with a path that is put together), or that goes on from what \
                 an earlier call drew (`ggsave()` without `plot`). Make the result again \
                 in a session started for it, or in one call that reads the data from \
                 its file."
            }
            Self::ScriptInputsUnknown => {
                "The step ran this script, and no data file the script opens is on record. \
                 Read the script and state the step's `reads`, or `no_inputs` when it opens \
                 no data."
            }
            Self::ReadUnconfirmed => {
                "The step is said to read this file, but neither its code nor the scripts \
                 it ran name it."
            }
            Self::CodeMissing => "The code of the step that made this file was not kept.",
            Self::EnvironmentMissing => {
                "The environment of the step that made this file was not recorded. A \
                 command in a conversation never has it. A Python or R session reports the \
                 interpreter and packages it runs with, and so do the Python and R that a \
                 run starts, unless they could not be reached: `Rscript --vanilla`, \
                 `python -I`, a container, a scheduler job that does not pass the \
                 environment on, a run on Windows, or a run from before this was kept. A \
                 run that started both Python and R needs both."
            }
            Self::PremiseChanged => {
                "This starting file differs from when it was declared. Declare it again \
                 with `repin` once the user confirms the new content is meant."
            }
            Self::PremiseMissing => {
                "This starting file can no longer be read in the project folder."
            }
            Self::TraceCut => "The chain goes on from here; it was not followed further.",
            Self::OpenPoint => "Raised by the assistant.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapBy {
    /// Found by comparing the derivation with the records.
    Checker,
    /// The assistant's own judgment, to be confirmed by the researcher.
    Assistant,
}

impl GapBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Checker => "checker",
            Self::Assistant => "assistant",
        }
    }
}

/// What a derivation lacks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub code: GapCode,
    pub subject: String,
    pub by: GapBy,
    /// When the researcher confirmed a point the assistant raised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<i64>,
}

/// A starting point or an open point of a derivation, as the researcher
/// names it when confirming.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "point", rename_all = "snake_case")]
pub enum Point {
    /// A starting point, by its path, kind and the content it was declared
    /// with.
    Premise {
        path: String,
        kind: PremiseKind,
        #[serde(default)]
        sha256: Option<String>,
    },
    /// A point the assistant raised, by its sentence.
    OpenPoint { subject: String },
}

/// A file of the paper the derivation was checked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub version_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// What the assistant said about the step that made `file`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepNote {
    pub file: String,
    #[serde(default)]
    pub does: String,
    #[serde(default)]
    pub reads: Vec<String>,
    /// Where the content comes from, when the step is said to read no data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_inputs: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Derivation {
    pub schema: u32,
    pub level: Level,
    pub checked_at: i64,
    #[serde(default)]
    pub targets: Vec<Target>,
    /// From the paper's file backwards.
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub premises: Vec<Premise>,
    #[serde(default)]
    pub gaps: Vec<Gap>,
    /// The assistant's notes as given, so the next check starts from them.
    #[serde(default)]
    pub said: Vec<StepNote>,
    /// Set when the steps did not all run in one environment. It is told
    /// beside the level and never changes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environments: Option<EnvironmentChanges>,
}

/// A derivation with the item it belongs to, as the paper's page reads it.
#[derive(Clone, Debug, Serialize)]
pub struct ItemDerivation {
    pub item_id: String,
    /// The item's files are no longer the ones this was checked for.
    pub stale: bool,
    #[serde(flatten)]
    pub derivation: Derivation,
}

/// Starting data the assistant declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OriginNote {
    pub path: String,
    pub what: String,
    /// Take the content it has now, replacing what was kept before.
    pub repin: bool,
}

/// What the assistant states in one check. A part left out stays as it was
/// stated before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    pub steps: Option<Vec<StepNote>>,
    pub origins: Option<Vec<OriginNote>>,
    pub open: Option<Vec<String>>,
}

fn tidy(path: &str) -> String {
    let mut path = path.trim().replace('\\', "/");
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_owned();
    }
    path
}

fn list<'a>(args: &'a Value, key: &str, limit: usize) -> Result<Option<&'a Vec<Value>>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(values)) => {
            ensure!(
                values.len() <= limit,
                "`{key}` takes at most {limit} entries"
            );
            Ok(Some(values))
        }
        Some(_) => bail!("`{key}` must be a list"),
    }
}

fn text(value: &Value, key: &str) -> Result<String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => {
            let text = text.trim();
            ensure!(
                text.chars().count() <= TEXT_LIMIT,
                "`{key}` is at most {TEXT_LIMIT} characters"
            );
            Ok(text.to_owned())
        }
        Some(_) => bail!("`{key}` must be text"),
    }
}

fn path(value: &Value, key: &str) -> Result<String> {
    let path = tidy(
        value
            .get(key)
            .and_then(Value::as_str)
            .with_context(|| format!("Each entry needs `{key}`: a file of the project"))?,
    );
    ensure!(!path.is_empty(), "`{key}` cannot be empty");
    ensure!(
        path.chars().count() <= PATH_LIMIT,
        "`{key}` is at most {PATH_LIMIT} characters"
    );
    Ok(path)
}

impl Notes {
    /// Reads `steps`, `origins` and `open` of a `derive` call.
    pub fn from_args(args: &Value) -> Result<Self> {
        let steps = match list(args, "steps", STEP_NOTES)? {
            Some(values) => {
                let mut steps: Vec<StepNote> = Vec::new();
                for value in values {
                    let file = path(value, "file")?;
                    ensure!(
                        !steps
                            .iter()
                            .any(|known| same_workspace_path(&known.file, &file)),
                        "`steps` names “{file}” twice"
                    );
                    let mut reads: Vec<String> = Vec::new();
                    for read in list(value, "reads", READS)?.into_iter().flatten() {
                        let read = tidy(read.as_str().context("`reads` lists file paths")?);
                        if !read.is_empty()
                            && !same_workspace_path(&read, &file)
                            && !reads.iter().any(|known| same_workspace_path(known, &read))
                        {
                            reads.push(read);
                        }
                    }
                    let no_inputs = match value.get("no_inputs") {
                        None | Some(Value::Null) => None,
                        Some(_) => Some(text(value, "no_inputs")?),
                    };
                    if let Some(source) = &no_inputs {
                        ensure!(
                            !source.is_empty(),
                            "Say in `no_inputs` where the content of “{file}” comes from"
                        );
                        ensure!(
                            reads.iter().all(|read| is_code(read)),
                            "“{file}” is said both to read data and to have `no_inputs`"
                        );
                    }
                    steps.push(StepNote {
                        file,
                        does: text(value, "does")?,
                        reads,
                        no_inputs,
                    });
                }
                Some(steps)
            }
            None => None,
        };
        let origins = match list(args, "origins", ORIGINS)? {
            Some(values) => {
                let mut origins: Vec<OriginNote> = Vec::new();
                for value in values {
                    let path = path(value, "path")?;
                    ensure!(
                        !origins
                            .iter()
                            .any(|known| same_workspace_path(&known.path, &path)),
                        "`origins` names “{path}” twice"
                    );
                    let what = text(value, "what")?;
                    ensure!(
                        !what.is_empty() || is_code(&path),
                        "Say in `what` where “{path}” came from"
                    );
                    origins.push(OriginNote {
                        path,
                        what,
                        repin: value.get("repin").and_then(Value::as_bool).unwrap_or(false),
                    });
                }
                Some(origins)
            }
            None => None,
        };
        let open = match list(args, "open", OPEN_POINTS)? {
            Some(values) => {
                let mut open: Vec<String> = Vec::new();
                for value in values {
                    let point = value.as_str().context("`open` lists sentences")?.trim();
                    ensure!(
                        point.chars().count() <= TEXT_LIMIT,
                        "An open point is at most {TEXT_LIMIT} characters"
                    );
                    if !point.is_empty() && !open.iter().any(|known| known == point) {
                        open.push(point.to_owned());
                    }
                }
                Some(open)
            }
            None => None,
        };
        Ok(Self {
            steps,
            origins,
            open,
        })
    }
}

/// Whether `text` names the file at `path`, by its path or by its name.
fn mentions(text: &str, path: &str) -> bool {
    fn names(text: &str, needle: &str) -> bool {
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        !needle.is_empty()
            && text.match_indices(needle).any(|(at, _)| {
                let before = text[..at].chars().next_back();
                let mut after = text[at + needle.len()..].chars();
                let next = after.next();
                !before.is_some_and(word)
                    && !next.is_some_and(word)
                    && !(next == Some('.') && after.next().is_some_and(char::is_alphanumeric))
            })
    }
    let text = text.replace('\\', "/");
    let name = path.rsplit('/').next().unwrap_or(path);
    names(&text, path) || (name.contains('.') && names(&text, name))
}

/// The path a result goes by: in the project folder, or its file name.
fn file_path(found: &ArtifactVersionContext) -> String {
    found
        .logical_key
        .as_deref()
        .and_then(workspace_path_of)
        .map(tidy)
        .unwrap_or_else(|| found.filename.clone())
}

/// Whether the run's record holds the checksum of what it left. An output
/// registered by its address alone has none.
fn kept_as_left(found: &ArtifactVersionContext) -> bool {
    found.version.capture_timing == ArtifactCaptureTiming::AtCreation
        && found.version.checksum.is_some()
}

/// The checksum of a project file as it is now.
async fn pin(root: &Path, path: &str) -> Option<String> {
    let file = wisp_tools::safety::resolve_under_root(root, path).ok()?;
    tokio::task::spawn_blocking(move || {
        hash_file(&file, PIN_LIMIT)
            .ok()
            .flatten()
            .map(|(sha256, _)| sha256)
    })
    .await
    .ok()
    .flatten()
}

/// The scripts among `reads`, as they are now.
async fn scripts(root: &Path, reads: &[String]) -> Vec<String> {
    let files: Vec<_> = reads
        .iter()
        .filter(|path| is_code(path))
        .filter_map(|path| wisp_tools::safety::resolve_under_root(root, path).ok())
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    tokio::task::spawn_blocking(move || {
        files
            .iter()
            .filter(|file| {
                std::fs::metadata(file)
                    .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= SCRIPT_LIMIT)
            })
            .filter_map(|file| std::fs::read(file).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Starting data as declared for this check.
struct Declared {
    path: String,
    what: String,
    /// The checksum and date it was given before, kept unless it is pinned
    /// again.
    pin: Option<(Option<String>, i64)>,
    used: bool,
}

/// A step that an earlier check took to read no data, as declared.
struct InputFree {
    path: String,
    execution_id: String,
    declared_at: i64,
}

enum Next {
    /// An exact registered content.
    Version(Box<ArtifactVersionContext>),
    /// A file as it was when something read it at `before`. `content` is
    /// the checksum of what was read, where the reader's record kept it.
    Path {
        path: String,
        before: i64,
        /// The executions the chain came back through, which all ran later
        /// than whatever made this.
        later: Vec<String>,
        content: Option<String>,
        /// The reader wrote the file again, so this is what it held before.
        rewritten: bool,
    },
    /// An object in a session's memory, at a call that made it or had it in
    /// hand before the step that used it.
    Memory {
        name: String,
        call: Box<LastWriter>,
        later: Vec<String>,
    },
}

struct Trace<'a> {
    store: &'a Store,
    project: &'a str,
    root: &'a Path,
    now: i64,
    said: &'a [StepNote],
    /// Whether `said` was stated for this check, not kept from an earlier one.
    said_now: bool,
    /// What an earlier check started from.
    earlier: &'a [Premise],
    input_free: Vec<InputFree>,
    declared: Vec<Declared>,
    steps: Vec<Step>,
    premises: Vec<Premise>,
    gaps: Vec<Gap>,
    seen: Vec<String>,
    executions: Vec<String>,
    runs: Vec<String>,
    /// What the interpreters of an execution or a run said about themselves,
    /// by its id.
    environments: Vec<(String, Vec<Interpreter>)>,
    /// The code of the steps.
    code: Vec<String>,
    queue: VecDeque<Next>,
}

impl<'a> Trace<'a> {
    /// Keeps the environment an execution is recorded to have run in, to be
    /// compared with those of the other steps. A command has none: an older
    /// record names the app's own Python for it, whatever the command ran.
    async fn observe(&mut self, log: &ExecLog) -> Result<()> {
        self.code.push(log.source.clone());
        if !log.environment_known() {
            return Ok(());
        }
        let Some(hash) = log.env_hash.as_deref() else {
            return Ok(());
        };
        let Some(kept) = self.store.get_environment_snapshot(hash).await? else {
            return Ok(());
        };
        let told = serde_json::from_str::<Value>(&kept.snapshot_json)
            .ok()
            .as_ref()
            .and_then(Interpreter::from_report);
        self.environments
            .push((log.id.clone(), told.into_iter().collect()));
        Ok(())
    }

    /// The environments of the steps side by side, once the chain is followed.
    fn environments(&self) -> Option<EnvironmentChanges> {
        let mut observed = Vec::new();
        for step in &self.steps {
            let by = step.execution_id.as_ref().or(step.run_id.as_ref());
            for (_, interpreters) in self.environments.iter().filter(|(id, _)| Some(id) == by) {
                for interpreter in interpreters {
                    observed.push((step.produces.clone(), interpreter.clone()));
                }
            }
        }
        paper_environments::compare(observed, &self.code)
    }

    fn gap(&mut self, code: GapCode, subject: &str) {
        if !self
            .gaps
            .iter()
            .any(|gap| gap.code == code && gap.subject == subject)
        {
            self.gaps.push(Gap {
                code,
                subject: subject.to_owned(),
                by: GapBy::Checker,
                confirmed_at: None,
            });
        }
    }

    fn said_of(&self, path: &str) -> Option<&'a StepNote> {
        self.said
            .iter()
            .find(|note| same_workspace_path(&note.file, path))
    }

    /// What was said of the next step that made `path`. Of several, it is
    /// about the one the trace comes to first.
    fn note(&self, path: &str) -> Option<&'a StepNote> {
        self.said_of(path).filter(|_| {
            !self
                .steps
                .iter()
                .any(|step| same_workspace_path(&step.produces, path))
        })
    }

    /// False for a file the trace already went through.
    fn visit(&mut self, path: &str) -> bool {
        if self.seen.iter().any(|seen| same_workspace_path(seen, path)) {
            return false;
        }
        self.seen.push(path.to_owned());
        true
    }

    async fn follow(&mut self) -> Result<()> {
        while let Some(next) = self.queue.pop_front() {
            if self.steps.len() >= STEP_LIMIT {
                let (subject, rewritten) = match &next {
                    Next::Version(found) => (file_path(found), false),
                    Next::Path {
                        path, rewritten, ..
                    } => (path.clone(), *rewritten),
                    Next::Memory { name, .. } => (name.clone(), true),
                };
                if rewritten
                    || !self
                        .seen
                        .iter()
                        .any(|seen| same_workspace_path(seen, &subject))
                {
                    self.gap(GapCode::TraceCut, &subject);
                    break;
                }
                continue;
            }
            match next {
                Next::Version(found) => self.version(&found, false).await?,
                Next::Path {
                    path,
                    before,
                    later,
                    content,
                    rewritten,
                } => self.path(&path, before, later, content, rewritten).await?,
                Next::Memory { name, call, later } => self.memory_step(name, *call, later).await?,
            }
        }
        Ok(())
    }

    async fn version(&mut self, found: &ArtifactVersionContext, target: bool) -> Result<()> {
        let path = file_path(found);
        if !self.visit(&path) {
            return Ok(());
        }
        let version = &found.version;
        if let Some(run_id) = version.producing_run_id.as_deref() {
            if self
                .run_step(&path, run_id, kept_as_left(found), false)
                .await?
            {
                return Ok(());
            }
        } else if let Some(made) = recorded_execution(self.store, found).await? {
            let proof = if made.content_matched {
                Proof::Verified
            } else {
                self.gap(GapCode::ContentNotKept, &path);
                Proof::Recorded
            };
            return self
                .execution_step(
                    &path,
                    made.log,
                    made.conversation,
                    made.created_at,
                    proof,
                    Vec::new(),
                )
                .await;
        } else if let Some(checksum) = version.checksum.as_deref() {
            let writer = self
                .store
                .last_writer(
                    self.project,
                    &path,
                    version.created_at.saturating_add(RECORDING_DELAY_SECS),
                    &[],
                )
                .await?;
            if writer
                .and_then(|writer| writer.left)
                .is_some_and(|left| left != checksum)
            {
                self.gap(GapCode::ChangedAfterCode, &path);
            }
        }
        self.unrecorded(
            &path,
            target,
            version.created_at,
            version.checksum.clone(),
            false,
        )
        .await
    }

    async fn path(
        &mut self,
        path: &str,
        before: i64,
        later: Vec<String>,
        content: Option<String>,
        rewritten: bool,
    ) -> Result<()> {
        // What a file held before it was rewritten is looked for apart: that
        // the trace met the file says nothing about it, nor the other way
        // round. `execution_step` ends where both lead to the same step.
        if !rewritten && !self.visit(path) {
            return Ok(());
        }
        let unknown = rewritten && content.is_none();
        if unknown {
            self.gap(GapCode::ContentNotKept, path);
        }
        let writer = self
            .store
            .last_writer(self.project, path, before, &later)
            .await?;
        let by_run = self
            .store
            .get_latest_artifact_version_context(&logical_artifact_id(
                self.project,
                &format!("path:{path}"),
            ))
            .await?
            .filter(|found| {
                found.project_id == self.project
                    && found.version.producing_run_id.is_some()
                    && found.version.created_at <= before.saturating_add(RECORDING_DELAY_SECS)
            });
        // Whichever wrote the file last made what was read.
        let by_run = by_run.filter(|found| {
            writer
                .as_ref()
                .is_none_or(|writer| found.version.created_at > writer.created_at)
        });
        if let Some(found) = by_run {
            let version = &found.version;
            let run_id = version.producing_run_id.clone().unwrap_or_default();
            // The reader is known to have read something else than the run left.
            let other = content
                .as_deref()
                .zip(version.checksum.as_deref())
                .is_some_and(|(read, left)| read != left);
            if other {
                self.gap(GapCode::ChangedAfterCode, path);
            }
            let exact = !other && !unknown && kept_as_left(&found);
            if self.run_step(path, &run_id, exact, other).await? {
                return Ok(());
            }
        } else if let Some(writer) = writer {
            let proof = match (writer.left.as_deref(), content.as_deref()) {
                // The reader is known to have read something else than this
                // code left: the file was changed in between.
                (Some(left), Some(read)) if left != read => {
                    self.gap(GapCode::ChangedAfterCode, path);
                    Proof::Recorded
                }
                (Some(_), _) if unknown => Proof::Recorded,
                (Some(_), _) => Proof::Verified,
                (None, _) => {
                    self.gap(GapCode::ContentNotKept, path);
                    Proof::Recorded
                }
            };
            return self
                .execution_step(
                    path,
                    writer.log,
                    writer.conversation,
                    writer.created_at,
                    proof,
                    later,
                )
                .await;
        }
        self.unrecorded(path, false, before, content, rewritten)
            .await
    }

    /// The files a step is said to read beyond the recorded ones, each
    /// checked against the code that ran.
    async fn said_reads(
        &mut self,
        path: &str,
        reads: &mut Vec<String>,
        mut code: Vec<String>,
    ) -> Vec<String> {
        let mut extra: Vec<String> = Vec::new();
        for read in self
            .note(path)
            .map(|note| note.reads.as_slice())
            .unwrap_or_default()
        {
            if !reads.iter().any(|known| same_workspace_path(known, read)) {
                extra.push(read.clone());
            }
        }
        if extra.is_empty() {
            return extra;
        }
        code.extend(scripts(self.root, reads).await);
        for read in &extra {
            if !code.iter().any(|text| mentions(text, read)) {
                self.gap(GapCode::ReadUnconfirmed, read);
            }
            reads.push(read.clone());
        }
        extra
    }

    /// Whether the step that made `path` is declared to read no data, which
    /// is then a starting point. Said for an earlier check, it holds only for
    /// the execution it was said about: later code may well read something.
    fn declared_input_free(&mut self, path: &str, execution_id: &str) -> bool {
        let Some(what) = self.said_of(path).and_then(|note| note.no_inputs.clone()) else {
            return false;
        };
        let earlier = self
            .input_free
            .iter()
            .find(|step| step.execution_id == execution_id && same_workspace_path(&step.path, path))
            .map(|step| step.declared_at);
        if earlier.is_none() && !self.said_now {
            return false;
        }
        self.premises.push(Premise {
            path: path.to_owned(),
            kind: PremiseKind::NoInput,
            what,
            sha256: None,
            declared_at: earlier.unwrap_or(self.now),
            confirmed_at: None,
        });
        true
    }

    async fn execution_step(
        &mut self,
        path: &str,
        log: ExecLog,
        conversation: Option<String>,
        at: i64,
        proof: Proof,
        mut later: Vec<String>,
    ) -> Result<()> {
        if self.steps.iter().any(|step| {
            step.execution_id.as_ref() == Some(&log.id) && same_workspace_path(&step.produces, path)
        }) {
            return Ok(());
        }
        // One execution may have made several of the files.
        if !self.executions.contains(&log.id) {
            self.executions.push(log.id.clone());
            if log.source.trim().is_empty() {
                self.gap(GapCode::CodeMissing, path);
            }
            if !log.environment_known() {
                self.gap(GapCode::EnvironmentMissing, path);
            }
            self.observe(&log).await?;
        }
        let mut reads: Vec<String> = log.files_read.iter().map(|read| tidy(read)).collect();
        self.said_reads(path, &mut reads, vec![log.source.clone()])
            .await;
        let rewritten = |read: &str| {
            log.files_written
                .iter()
                .any(|written| same_workspace_path(&tidy(written), read))
        };
        later.push(log.id.clone());
        let takes = self.taken_from_session(&log.id, &later).await?;
        // Whatever the step used beyond its code is not on record.
        if reads.iter().all(|read| is_code(read)) && !self.declared_input_free(path, &log.id) {
            // A script that the step changed is not one that it ran.
            let ran: Vec<&str> = reads
                .iter()
                .map(String::as_str)
                .filter(|read| !rewritten(read))
                .collect();
            if !ran.is_empty() {
                self.gap(GapCode::ScriptInputsUnknown, &ran.join(", "));
            } else if !is_code(path) && takes.is_empty() {
                // A script that was written down holds no data, and what came
                // from the session's memory is followed there.
                self.gap(GapCode::InputsUnrecorded, path);
            }
        }
        let kept = self.store.inputs_of_execution(&log.id).await?;
        for read in &reads {
            self.queue.push_back(Next::Path {
                path: read.clone(),
                before: at,
                later: later.clone(),
                rewritten: rewritten(read),
                content: kept
                    .iter()
                    .find(|file| same_workspace_path(&file.path, read))
                    .map(|file| file.sha256.clone()),
            });
        }
        let cell = format!("{} #{}", log.language, log.cell_index);
        self.steps.push(Step {
            produces: path.to_owned(),
            proof,
            execution_id: Some(log.id),
            run_id: None,
            made_by: Some(
                match conversation.filter(|title| !title.trim().is_empty()) {
                    Some(title) => format!("{title} · {cell}"),
                    None => cell,
                },
            ),
            does: self
                .note(path)
                .map(|note| note.does.clone())
                .unwrap_or_default(),
            reads,
            takes,
            memory: false,
        });
        Ok(())
    }

    /// The names a call took from the memory of its session, as the session
    /// said. Each is followed to the calls that made the object or had it in
    /// hand; one of those that is not on record is a gap, because nobody
    /// knows what it did. Nothing for a call from before this was kept.
    async fn taken_from_session(
        &mut self,
        execution_id: &str,
        later: &[String],
    ) -> Result<Vec<String>> {
        let Some(session) = self.store.session_of_execution(execution_id).await? else {
            return Ok(Vec::new());
        };
        let mut names = Vec::new();
        for used in session["uses"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let Some(name) = used["name"].as_str().filter(|name| !name.is_empty()) else {
                continue;
            };
            let calls: Vec<&str> = used["calls"]
                .as_array()
                .map(|calls| calls.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let mut known = used["complete"] == true && !calls.is_empty();
            for call in calls {
                match self
                    .store
                    .execution_of_session_call(self.project, call)
                    .await?
                {
                    Some(found) => self.queue.push_back(Next::Memory {
                        name: name.to_owned(),
                        call: Box::new(found),
                        later: later.to_vec(),
                    }),
                    None => known = false,
                }
            }
            if !known {
                self.gap(GapCode::MemoryUnrecorded, name);
            }
            names.push(name.to_owned());
        }
        if session["complete"] != true {
            // More names than the session listed.
            self.gap(GapCode::MemoryUnrecorded, "…");
        }
        Ok(names)
    }

    /// A call that made an object in its session's memory, or had it in hand
    /// before the step that used it.
    async fn memory_step(
        &mut self,
        name: String,
        call: LastWriter,
        mut later: Vec<String>,
    ) -> Result<()> {
        let LastWriter {
            log,
            conversation,
            created_at: at,
            ..
        } = call;
        // One call may have had several of the objects in hand.
        if let Some(step) = self
            .steps
            .iter_mut()
            .find(|step| step.memory && step.execution_id.as_ref() == Some(&log.id))
        {
            if !step.produces.split(", ").any(|known| known == name) {
                step.produces = format!("{}, {name}", step.produces);
            }
            return Ok(());
        }
        if !self.executions.contains(&log.id) {
            self.executions.push(log.id.clone());
            if log.source.trim().is_empty() {
                self.gap(GapCode::CodeMissing, &name);
            }
            if !log.environment_known() {
                self.gap(GapCode::EnvironmentMissing, &name);
            }
            self.observe(&log).await?;
        }
        let reads: Vec<String> = log.files_read.iter().map(|read| tidy(read)).collect();
        later.push(log.id.clone());
        let takes = self.taken_from_session(&log.id, &later).await?;
        let kept = self.store.inputs_of_execution(&log.id).await?;
        for read in &reads {
            self.queue.push_back(Next::Path {
                path: read.clone(),
                before: at,
                later: later.clone(),
                rewritten: log
                    .files_written
                    .iter()
                    .any(|written| same_workspace_path(&tidy(written), read)),
                content: kept
                    .iter()
                    .find(|file| same_workspace_path(&file.path, read))
                    .map(|file| file.sha256.clone()),
            });
        }
        let cell = format!("{} #{}", log.language, log.cell_index);
        self.steps.push(Step {
            does: self
                .said_of(&name)
                .map(|note| note.does.clone())
                .unwrap_or_default(),
            produces: name,
            proof: Proof::Session,
            execution_id: Some(log.id),
            run_id: None,
            made_by: Some(
                match conversation.filter(|title| !title.trim().is_empty()) {
                    Some(title) => format!("{title} · {cell}"),
                    None => cell,
                },
            ),
            reads,
            takes,
            memory: true,
        });
        Ok(())
    }

    /// False when the run is no longer on record.
    async fn run_step(
        &mut self,
        path: &str,
        run_id: &str,
        exact: bool,
        // Something else was read than the run left; the caller says so.
        other: bool,
    ) -> Result<bool> {
        if self.steps.iter().any(|step| {
            step.run_id.as_deref() == Some(run_id) && same_workspace_path(&step.produces, path)
        }) {
            return Ok(true);
        }
        let Some(run) = self.store.get_run(run_id).await? else {
            return Ok(false);
        };
        let code = self.store.list_run_code_snapshots(run_id).await?;
        let inputs = self.store.list_run_inputs(run_id).await?;
        let at = run.started_at.unwrap_or(run.created_at);
        if !exact && !other {
            self.gap(GapCode::ContentNotKept, path);
        }
        if !self.runs.contains(&run.id) {
            self.runs.push(run.id.clone());
            if code
                .iter()
                .all(|snapshot| snapshot.source_text.trim().is_empty())
            {
                self.gap(GapCode::CodeMissing, path);
            }
            if !environment_captured(&run.env_snapshot_json) {
                self.gap(GapCode::EnvironmentMissing, path);
            }
            // What its interpreters said holds for each of them, also when
            // another one of the run left no report.
            self.environments
                .push((run.id.clone(), Interpreter::of_run(&run.env_snapshot_json)));
            self.code.extend(
                code.iter()
                    .map(|snapshot| snapshot.source_text.clone())
                    .chain(run.command.clone()),
            );
        }
        let mut reads: Vec<String> = Vec::new();
        for input in &inputs {
            if let Some(version) = input.artifact_version_id.as_deref() {
                if let Some(found) = self.store.get_artifact_version_context(version).await? {
                    reads.push(file_path(&found));
                    self.queue.push_back(Next::Version(Box::new(found)));
                    continue;
                }
            }
            if let Some(resource) = input.external_resource_id.as_deref() {
                if let Some(found) = self.store.get_external_resource(resource).await? {
                    reads.push(found.uri.clone());
                    self.external(found);
                    continue;
                }
            }
            let read = tidy(workspace_path_of(&input.source_ref).unwrap_or(&input.source_ref));
            if !read.is_empty() {
                reads.push(read.clone());
                self.queue.push_back(Next::Path {
                    path: read,
                    before: at,
                    later: Vec::new(),
                    content: None,
                    rewritten: false,
                });
            }
        }
        let code: Vec<String> = code
            .into_iter()
            .map(|snapshot| snapshot.source_text)
            .chain(run.command.clone())
            .collect();
        for read in self.said_reads(path, &mut reads, code).await {
            self.queue.push_back(Next::Path {
                path: read,
                before: at,
                later: Vec::new(),
                content: None,
                rewritten: false,
            });
        }
        self.steps.push(Step {
            produces: path.to_owned(),
            proof: if exact {
                Proof::Verified
            } else {
                Proof::Recorded
            },
            execution_id: None,
            run_id: Some(run.id),
            made_by: Some(run.title),
            does: self
                .note(path)
                .map(|note| note.does.clone())
                .unwrap_or_default(),
            reads,
            takes: Vec::new(),
            memory: false,
        });
        Ok(true)
    }

    fn external(&mut self, resource: ExternalResource) {
        if !self.visit(&resource.uri) {
            return;
        }
        self.premises.push(Premise {
            what: match &resource.version {
                Some(version) => format!("{} {version}", resource.kind),
                None => resource.kind.clone(),
            },
            path: resource.uri,
            kind: PremiseKind::External,
            sha256: resource.checksum,
            declared_at: resource.created_at,
            confirmed_at: None,
        });
    }

    /// A file nothing on record made: a stated step, a starting point, or a
    /// gap. `known` is its content where the record holds it.
    async fn unrecorded(
        &mut self,
        path: &str,
        target: bool,
        before: i64,
        known: Option<String>,
        rewritten: bool,
    ) -> Result<()> {
        if let Some(note) = self.note(path) {
            self.gap(GapCode::StepAsserted, path);
            for read in &note.reads {
                self.queue.push_back(Next::Path {
                    path: read.clone(),
                    before,
                    later: Vec::new(),
                    content: None,
                    rewritten: false,
                });
            }
            self.steps.push(Step {
                produces: path.to_owned(),
                proof: Proof::Asserted,
                execution_id: None,
                run_id: None,
                made_by: None,
                does: note.does.clone(),
                reads: note.reads.clone(),
                takes: Vec::new(),
                memory: false,
            });
            return Ok(());
        }
        let kind = if is_code(path) {
            PremiseKind::Code
        } else {
            PremiseKind::Data
        };
        if let Some(at) = self
            .declared
            .iter()
            .position(|declared| same_workspace_path(&declared.path, path))
        {
            for declared in &mut self.declared {
                declared.used |= same_workspace_path(&declared.path, path);
            }
            let what = self.declared[at].what.clone();
            let earlier = self.declared[at].pin.clone();
            self.premise(path, kind, what, earlier, known, rewritten)
                .await;
            return Ok(());
        }
        if !target && kind == PremiseKind::Code {
            // A script the project holds needs no declaration.
            let earlier = self
                .earlier
                .iter()
                .find(|premise| {
                    premise.kind == PremiseKind::Code && same_workspace_path(&premise.path, path)
                })
                .map(|premise| {
                    (
                        premise.what.clone(),
                        premise.sha256.clone(),
                        premise.declared_at,
                    )
                });
            let (what, earlier) = match earlier {
                Some((what, sha256, at)) => (what, Some((sha256, at))),
                None => (String::new(), None),
            };
            self.premise(path, kind, what, earlier, known, rewritten)
                .await;
            return Ok(());
        }
        self.gap(
            if target {
                GapCode::StepMissing
            } else {
                GapCode::InputUnexplained
            },
            path,
        );
        Ok(())
    }

    async fn premise(
        &mut self,
        path: &str,
        kind: PremiseKind,
        what: String,
        earlier: Option<(Option<String>, i64)>,
        known: Option<String>,
        rewritten: bool,
    ) {
        // The record already holds the exact content that was read. Once the
        // file was rewritten, the project folder no longer does.
        let recorded = known.is_some() || rewritten;
        let current = match known {
            Some(sha256) => Some(sha256),
            None if rewritten => None,
            None => pin(self.root, path).await,
        };
        let (sha256, declared_at) = match earlier {
            Some((Some(kept), at)) if !recorded => {
                match &current {
                    Some(current) if *current != kept => self.gap(GapCode::PremiseChanged, path),
                    None => self.gap(GapCode::PremiseMissing, path),
                    _ => {}
                }
                (Some(kept), at)
            }
            Some((_, at)) => (current, at),
            None => (current, self.now),
        };
        if self.premises.iter().any(|premise| {
            premise.kind == kind
                && premise.sha256 == sha256
                && same_workspace_path(&premise.path, path)
        }) {
            return;
        }
        self.premises.push(Premise {
            path: path.to_owned(),
            kind,
            what,
            sha256,
            declared_at,
            confirmed_at: None,
        });
    }
}

fn grade(targets: &[Target], steps: &[Step], premises: &[Premise], gaps: &[Gap]) -> Level {
    if targets.is_empty() {
        return Level::None;
    }
    let verified = targets.iter().all(|target| {
        steps.iter().any(|step| {
            step.proof == Proof::Verified && same_workspace_path(&step.produces, &target.path)
        })
    });
    if verified {
        return if gaps.iter().all(|gap| gap.by != GapBy::Checker) {
            Level::Closed
        } else {
            Level::LastStep
        };
    }
    let declared = targets.iter().any(|target| {
        premises
            .iter()
            .any(|premise| same_workspace_path(&premise.path, &target.path))
    });
    if steps.is_empty() && !declared {
        Level::None
    } else {
        Level::Stated
    }
}

fn is_target(binding: &EvidenceBinding, item_id: &str) -> bool {
    binding.item_id.as_deref() == Some(item_id)
        && binding.source_kind == EvidenceSourceKind::ArtifactVersion
        && binding.selection_state == EvidenceSelectionState::Selected
}

/// The derivation kept with a figure or table, if it has one.
pub fn read(item: &PublicationItem) -> Option<Derivation> {
    let metadata: Value = serde_json::from_str(&item.metadata_json).ok()?;
    serde_json::from_value(metadata.get(METADATA_KEY)?.clone()).ok()
}

/// Whether the item's files are no longer the ones `derivation` was checked
/// for, so that it has to be checked again.
pub fn is_stale(derivation: &Derivation, item_id: &str, bindings: &[EvidenceBinding]) -> bool {
    let mut now: Vec<&str> = bindings
        .iter()
        .filter(|binding| is_target(binding, item_id))
        .filter_map(|binding| binding.artifact_version_id.as_deref())
        .collect();
    let mut then: Vec<&str> = derivation
        .targets
        .iter()
        .map(|target| target.version_id.as_str())
        .collect();
    now.sort_unstable();
    then.sort_unstable();
    now != then
}

/// The derivations of a version's figures and tables.
pub fn of_items(items: &[PublicationItem], bindings: &[EvidenceBinding]) -> Vec<ItemDerivation> {
    items
        .iter()
        .filter_map(|item| {
            let derivation = read(item)?;
            Some(ItemDerivation {
                stale: is_stale(&derivation, &item.id, bindings),
                item_id: item.id.clone(),
                derivation,
            })
        })
        .collect()
}

/// How many of a derivation's starting points and of the points the assistant
/// raised the researcher confirmed, and how many there are.
pub fn confirmed_of(derivation: &Derivation) -> (usize, usize) {
    let points: Vec<bool> = derivation
        .premises
        .iter()
        .map(|premise| premise.confirmed_at.is_some())
        .chain(
            derivation
                .gaps
                .iter()
                .filter(|gap| gap.by == GapBy::Assistant)
                .map(|gap| gap.confirmed_at.is_some()),
        )
        .collect();
    (
        points.iter().filter(|confirmed| **confirmed).count(),
        points.len(),
    )
}

/// A derivation in a few words, for a list of the paper's items.
pub fn summary(item: &PublicationItem, bindings: &[EvidenceBinding]) -> Option<String> {
    let derivation = read(item)?;
    let gaps = derivation
        .gaps
        .iter()
        .filter(|gap| gap.by == GapBy::Checker)
        .count();
    let mut text = format!("{}, {gaps} gaps", derivation.level.as_str());
    if derivation.environments.is_some() {
        text.push_str(", its steps ran in more than one environment");
    }
    let (confirmed, points) = confirmed_of(&derivation);
    if confirmed > 0 {
        text.push_str(&format!(
            ", the researcher confirmed {confirmed} of {points} starting and open points"
        ));
    }
    if is_stale(&derivation, &item.id, bindings) {
        text.push_str(", checked for other files than it has now");
    }
    Some(text)
}

/// A checked derivation, with what the check has to tell beyond it.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub derivation: Derivation,
    /// Declared starting data that no step reads.
    pub unused_origins: Vec<String>,
}

impl Outcome {
    /// What the assistant is told.
    pub fn report(&self) -> Value {
        let derivation = &self.derivation;
        let found: Vec<&Gap> = derivation
            .gaps
            .iter()
            .filter(|gap| gap.by == GapBy::Checker)
            .collect();
        let next = if found.is_empty() {
            "Nothing is missing on record. Tell the user the level and the starting points it \
             rests on."
        } else {
            "Tell the user the level and each gap in plain words. Close a gap only by what is \
             true: read the scripts and state `reads`, declare data that entered the project \
             from outside in `origins` saying from where, or make the file again in a \
             conversation so its code is recorded. Never declare a file the project's own code \
             made as starting data, never state a step you did not find in the code, and \
             never say `no_inputs` of code that uses a variable it does not set itself."
        };
        json!({
            "level": derivation.level.as_str(),
            "level_means": derivation.level.meaning(),
            "steps": derivation.steps.iter().map(|step| json!({
                "file": step.produces,
                "backed": step.proof.as_str(),
                "made_by": step.made_by,
                "does": step.does,
                "reads": step.reads,
                "takes_from_session_memory": step.takes,
                "in_session_memory": step.memory,
            })).collect::<Vec<_>>(),
            "starting_points": derivation.premises.iter().map(|premise| json!({
                "path": premise.path,
                "kind": premise.kind.as_str(),
                "what": premise.what,
                // Nothing was read whose content could be kept.
                "content_kept": (premise.kind != PremiseKind::NoInput)
                    .then_some(premise.sha256.is_some()),
                "confirmed_by_researcher": premise.confirmed_at.is_some(),
            })).collect::<Vec<_>>(),
            "gaps": found.iter().map(|gap| json!({
                "code": gap.code.as_str(),
                "about": gap.subject,
                "means": gap.code.meaning(),
            })).collect::<Vec<_>>(),
            "open_points": derivation.gaps.iter()
                .filter(|gap| gap.by == GapBy::Assistant && gap.confirmed_at.is_none())
                .map(|gap| gap.subject.clone())
                .collect::<Vec<_>>(),
            // Only the researcher confirms, on the paper's page.
            "open_points_confirmed_by_researcher": derivation.gaps.iter()
                .filter(|gap| gap.by == GapBy::Assistant && gap.confirmed_at.is_some())
                .map(|gap| gap.subject.clone())
                .collect::<Vec<_>>(),
            "confirming": "Only the researcher confirms a starting point or an open point, on \
                           the paper's page. Say which are not confirmed yet, and never say one \
                           is confirmed that is not marked so here.",
            "origins_no_step_reads": self.unused_origins,
            "environments": derivation.environments.as_ref().map(|changes| json!({
                "means": "The steps did not all run in one environment. This is no gap and \
                          the level stays. Tell the user which steps ran with what, and let \
                          them judge whether it matters for the result; a methods section \
                          should name the versions each step really ran with.",
                "ran_in": changes.environments.iter().map(|environment| json!({
                    "language": environment.language,
                    "version": environment.version,
                    "platform": environment.platform,
                    "steps": environment.steps,
                    "more_steps": environment.more_steps,
                })).collect::<Vec<_>>(),
                // The values follow the environments of that language in order.
                "differs": changes.differences.iter()
                    .map(EnvironmentChanges::told)
                    .collect::<Vec<_>>(),
                "more_differences": changes.more,
            })),
            "next": next,
        })
    }
}

/// What a hint says about the subject of a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HintKind {
    /// One script of the project, and only one, writes the file.
    WrittenBy,
    /// The files the script opens.
    ScriptReads,
}

/// What the project's scripts, as they read now, suggest about a gap.
///
/// A hint is no record and no part of a derivation: nobody knows that the
/// script ran, or ran as it reads now, so it never changes a level. It tells
/// the assistant and the researcher where to look. A file a script writes is
/// no starting data, and a script names the files a step may have read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GapHint {
    pub code: GapCode,
    /// The subject of the gap the hint is about, as the gap has it.
    pub subject: String,
    pub kind: HintKind,
    pub script: String,
    /// Where the script writes the file. Zero for what a script reads.
    pub line: usize,
    /// What the script read before it wrote the file, or what it reads.
    pub files: Vec<String>,
}

/// The hints for the gaps of `derivation` that the records found, from what
/// `scripts` read and write.
pub fn hints(scripts: &[wisp_store::ScriptFiles], derivation: &Derivation) -> Vec<GapHint> {
    let mut hints = Vec::new();
    for gap in derivation
        .gaps
        .iter()
        .filter(|gap| gap.by == GapBy::Checker)
    {
        match gap.code {
            // Nothing on record made the file. A script that writes it says
            // where it may have come from.
            GapCode::StepMissing | GapCode::InputUnexplained => {
                let mut writers = scripts.iter().filter_map(|script| {
                    script
                        .writes
                        .iter()
                        .find(|(file, _)| same_workspace_path(&file.path, &gap.subject))
                        .map(|(file, before)| (script, file, before))
                });
                // Of several writers none is named, as in the relationship view.
                if let (Some((script, file, before)), None) = (writers.next(), writers.next()) {
                    hints.push(GapHint {
                        code: gap.code,
                        subject: gap.subject.clone(),
                        kind: HintKind::WrittenBy,
                        script: script.script.clone(),
                        line: file.line,
                        files: before.clone(),
                    });
                }
            }
            // The record names the scripts and not what they opened.
            GapCode::ScriptInputsUnknown => {
                for ran in gap.subject.split(", ") {
                    let Some(script) = scripts
                        .iter()
                        .find(|script| same_workspace_path(&script.script, ran))
                    else {
                        continue;
                    };
                    if script.reads.is_empty() {
                        continue;
                    }
                    hints.push(GapHint {
                        code: gap.code,
                        subject: gap.subject.clone(),
                        kind: HintKind::ScriptReads,
                        script: script.script.clone(),
                        line: 0,
                        files: script.reads.iter().map(|file| file.path.clone()).collect(),
                    });
                }
            }
            _ => {}
        }
    }
    hints
}

/// What the scripts under `root` read and write, for `hints`.
pub async fn project_scripts(root: &Path) -> Vec<wisp_store::ScriptFiles> {
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || wisp_store::script_files(&root))
        .await
        .unwrap_or_default()
}

/// The hints for the gaps of the figures and tables of a version, by item.
/// The scripts are read once, and only when one of the gaps can have a hint.
pub async fn hints_of_items(root: &Path, items: &[PublicationItem]) -> Vec<(String, Vec<GapHint>)> {
    let derived: Vec<(String, Derivation)> = items
        .iter()
        .filter_map(|item| Some((item.id.clone(), read(item)?)))
        .filter(|(_, derivation)| {
            derivation.gaps.iter().any(|gap| {
                gap.by == GapBy::Checker
                    && matches!(
                        gap.code,
                        GapCode::StepMissing
                            | GapCode::InputUnexplained
                            | GapCode::ScriptInputsUnknown
                    )
            })
        })
        .collect();
    if derived.is_empty() {
        return Vec::new();
    }
    let scripts = project_scripts(root).await;
    derived
        .into_iter()
        .map(|(item, derivation)| (item, hints(&scripts, &derivation)))
        .filter(|(_, hints)| !hints.is_empty())
        .collect()
}

/// Checks how `item` was derived against the project's records. Nothing is
/// written.
pub async fn check(
    store: &Store,
    project: &str,
    root: &Path,
    item: &PublicationItem,
    bindings: &[EvidenceBinding],
    notes: Notes,
    now: i64,
) -> Result<Outcome> {
    let earlier = read(item);
    let input_free: Vec<InputFree> = earlier
        .iter()
        .flat_map(|earlier| {
            earlier
                .premises
                .iter()
                .filter(|premise| premise.kind == PremiseKind::NoInput)
                .flat_map(|premise| {
                    // Of the steps that rewrote the file, those that read data
                    // are not meant.
                    earlier
                        .steps
                        .iter()
                        .filter(|step| {
                            same_workspace_path(&step.produces, &premise.path)
                                && step.reads.iter().all(|read| is_code(read))
                        })
                        .filter_map(|step| {
                            Some(InputFree {
                                path: premise.path.clone(),
                                execution_id: step.execution_id.clone()?,
                                declared_at: premise.declared_at,
                            })
                        })
                })
        })
        .collect();
    let (said, premises, open) = match earlier {
        Some(earlier) => (
            earlier.said,
            earlier.premises,
            earlier
                .gaps
                .into_iter()
                .filter(|gap| gap.by == GapBy::Assistant)
                .map(|gap| gap.subject)
                .collect(),
        ),
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    let said_now = notes.steps.is_some();
    let said = notes.steps.unwrap_or(said);
    let open: Vec<String> = notes.open.unwrap_or(open);
    let kept = |path: &str| {
        premises
            .iter()
            .find(|premise| {
                matches!(premise.kind, PremiseKind::Data | PremiseKind::Code)
                    && same_workspace_path(&premise.path, path)
            })
            .map(|premise| (premise.sha256.clone(), premise.declared_at))
    };
    let declared: Vec<Declared> = match notes.origins {
        Some(origins) => origins
            .into_iter()
            .map(|origin| Declared {
                pin: if origin.repin {
                    None
                } else {
                    kept(&origin.path)
                },
                path: origin.path,
                what: origin.what,
                used: false,
            })
            .collect(),
        None => premises
            .iter()
            .filter(|premise| premise.kind == PremiseKind::Data)
            .map(|premise| Declared {
                path: premise.path.clone(),
                what: premise.what.clone(),
                pin: Some((premise.sha256.clone(), premise.declared_at)),
                used: false,
            })
            .collect(),
    };

    let mut trace = Trace {
        store,
        project,
        root,
        now,
        said: &said,
        said_now,
        earlier: &premises,
        input_free,
        declared,
        steps: Vec::new(),
        premises: Vec::new(),
        gaps: Vec::new(),
        seen: Vec::new(),
        executions: Vec::new(),
        runs: Vec::new(),
        environments: Vec::new(),
        code: Vec::new(),
        queue: VecDeque::new(),
    };
    let mut targets = Vec::new();
    for binding in bindings
        .iter()
        .filter(|binding| is_target(binding, &item.id))
    {
        let Some(version_id) = binding.artifact_version_id.as_deref() else {
            continue;
        };
        let Some(found) = store.get_artifact_version_context(version_id).await? else {
            continue;
        };
        targets.push(Target {
            version_id: found.version.id.clone(),
            path: file_path(&found),
            sha256: found.version.checksum.clone(),
        });
        trace.version(&found, true).await?;
    }
    if targets.is_empty() {
        trace.gap(GapCode::NoFile, &item.title);
    }
    // A later step may be about what one of the files held before.
    let made_targets = trace.steps.len();
    trace.follow().await?;
    let environments = trace.environments();

    let Trace {
        declared,
        steps,
        premises: found,
        mut gaps,
        ..
    } = trace;
    let level = grade(&targets, &steps[..made_targets], &found, &gaps);
    gaps.extend(open.into_iter().map(|subject| Gap {
        code: GapCode::OpenPoint,
        subject,
        by: GapBy::Assistant,
        confirmed_at: None,
    }));
    Ok(Outcome {
        unused_origins: declared
            .into_iter()
            .filter(|declared| !declared.used)
            .map(|declared| declared.path)
            .collect(),
        derivation: Derivation {
            schema: SCHEMA,
            level,
            checked_at: now,
            targets,
            steps,
            premises: found,
            gaps,
            said,
            environments,
        },
    })
}

/// Checks how a figure or table of a draft was derived and keeps the result
/// with it.
pub async fn derive(
    store: &Store,
    project: &str,
    root: &Path,
    item: &PublicationItem,
    notes: Notes,
) -> Result<Outcome> {
    let bindings = store.list_evidence_bindings(&item.revision_id).await?;
    let now = chrono::Utc::now().timestamp();
    let mut outcome = check(store, project, root, item, &bindings, notes, now).await?;
    // A check reads files and can take a while. The item is saved as it is
    // now, so a title changed in the meantime stays, and so does what the
    // researcher confirmed or took back meanwhile.
    let current = store
        .list_publication_items(&item.revision_id)
        .await?
        .into_iter()
        .find(|current| current.id == item.id)
        .context("The item was taken out of the paper while it was checked")?;
    if let Some(kept) = read(&current) {
        keep_confirmations(&mut outcome.derivation, &kept);
    }
    keep(store, current, &outcome.derivation).await?;
    Ok(outcome)
}

/// Keeps a derivation with its item.
async fn keep(store: &Store, item: PublicationItem, derivation: &Derivation) -> Result<()> {
    let mut metadata = serde_json::from_str::<Value>(&item.metadata_json)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    metadata[METADATA_KEY] = serde_json::to_value(derivation)?;
    store
        .save_publication_item(&PublicationItem {
            metadata_json: metadata.to_string(),
            ..item
        })
        .await
}

/// Takes over what the researcher confirmed in `kept`. A starting point stays
/// confirmed while it is the same file with the same content and the same
/// statement of where it came from: anything else is another claim, which
/// nobody confirmed. A point the assistant raised stays confirmed, and stays
/// listed, though the assistant no longer raises it: the confirmation is the
/// researcher's, and no check takes it away.
fn keep_confirmations(derivation: &mut Derivation, kept: &Derivation) {
    for premise in &mut derivation.premises {
        premise.confirmed_at = kept
            .premises
            .iter()
            .find(|was| {
                was.kind == premise.kind
                    && was.sha256 == premise.sha256
                    && was.what == premise.what
                    && same_workspace_path(&was.path, &premise.path)
            })
            .and_then(|was| was.confirmed_at);
    }
    let raised = |gap: &Gap| gap.by == GapBy::Assistant;
    for gap in derivation.gaps.iter_mut().filter(|gap| raised(gap)) {
        gap.confirmed_at = None;
    }
    for was in kept
        .gaps
        .iter()
        .filter(|was| raised(was) && was.confirmed_at.is_some())
    {
        match derivation
            .gaps
            .iter_mut()
            .find(|gap| raised(gap) && gap.code == was.code && gap.subject == was.subject)
        {
            Some(gap) => gap.confirmed_at = was.confirmed_at,
            None => derivation.gaps.push(was.clone()),
        }
    }
}

/// Records that the researcher confirms one point of a draft item's
/// derivation, or no longer does, and returns the derivations of the version.
/// Called for the paper's page only: the assistant states and the checker
/// grades, and neither confirms.
pub async fn confirm(
    store: &Store,
    revision_id: &str,
    item_id: &str,
    point: &Point,
    confirmed: bool,
) -> Result<Vec<ItemDerivation>> {
    let revision = store
        .get_publication_revision(revision_id)
        .await?
        .context("That version of the paper no longer exists")?;
    ensure!(
        revision.state == PublicationRevisionState::Draft,
        "A finalized version of the paper keeps the derivations it was finalized with"
    );
    let item = store
        .list_publication_items(revision_id)
        .await?
        .into_iter()
        .find(|item| item.id == item_id)
        .context("That figure or table is no longer in the paper")?;
    let mut derivation = read(&item).context("This figure or table has not been checked yet")?;
    let at = match point {
        Point::Premise { path, kind, sha256 } => derivation
            .premises
            .iter_mut()
            .find(|premise| {
                premise.kind == *kind && premise.sha256 == *sha256 && premise.path == *path
            })
            .map(|premise| &mut premise.confirmed_at),
        Point::OpenPoint { subject } => derivation
            .gaps
            .iter_mut()
            .find(|gap| gap.by == GapBy::Assistant && gap.subject == *subject)
            .map(|gap| &mut gap.confirmed_at),
    }
    .context("The derivation no longer has that point. Check it again.")?;
    *at = confirmed.then(|| chrono::Utc::now().timestamp());
    keep(store, item, &derivation).await?;
    Ok(of_items(
        &store.list_publication_items(revision_id).await?,
        &store.list_evidence_bindings(revision_id).await?,
    ))
}

/// Whether an item of this kind has a derivation.
pub fn is_derivable(kind: PublicationItemKind) -> bool {
    matches!(
        kind,
        PublicationItemKind::Figure | PublicationItemKind::Table | PublicationItemKind::Supplement
    )
}

/// Checks the figures and tables `items` of a draft against the records as
/// they are now, without anything new being stated: what the assistant said
/// in an earlier check stands, and a figure nobody asked about is graded from
/// the records alone. Returns the derivations of the whole version.
///
/// An item without a file is passed over, since there is nothing to derive.
pub async fn recheck(
    store: &Store,
    project: &str,
    root: &Path,
    revision_id: &str,
    items: &[String],
) -> Result<Vec<ItemDerivation>> {
    let revision = store
        .get_publication_revision(revision_id)
        .await?
        .context("That version of the paper no longer exists")?;
    ensure!(
        revision.state == PublicationRevisionState::Draft,
        "A finalized version of the paper keeps the derivations it was finalized with"
    );
    let bindings = store.list_evidence_bindings(revision_id).await?;
    for item in store.list_publication_items(revision_id).await? {
        if items.contains(&item.id)
            && is_derivable(item.kind)
            && bindings.iter().any(|binding| is_target(binding, &item.id))
        {
            derive(store, project, root, &item, Notes::default()).await?;
        }
    }
    Ok(of_items(
        &store.list_publication_items(revision_id).await?,
        &store.list_evidence_bindings(revision_id).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_outputs;
    use crate::paper_results::tests::Project;
    use crate::paper_results::Place;

    /// What a conversation does when its code writes files, with its
    /// environment recorded.
    async fn execute(
        project: &Project,
        id: &str,
        source: &str,
        read: &[&str],
        files: &[(&str, &[u8])],
    ) {
        execute_in(
            project,
            id,
            ("python", Some("environment")),
            source,
            read,
            files,
        )
        .await;
    }

    async fn execute_in(
        project: &Project,
        id: &str,
        (language, environment): (&str, Option<&str>),
        source: &str,
        read: &[&str],
        files: &[(&str, &[u8])],
    ) {
        for (path, content) in files {
            project.write(path, content);
        }
        let written: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
        record(project, id, (language, environment), source, read, &written).await;
    }

    /// Records code that wrote `written`, as those files are now.
    async fn record(
        project: &Project,
        id: &str,
        (language, environment): (&str, Option<&str>),
        source: &str,
        read: &[&str],
        written: &[&str],
    ) {
        let written: Vec<String> = written.iter().map(|path| (*path).to_owned()).collect();
        project
            .store
            .insert_execution_log(&ExecLog {
                id: id.into(),
                frame_id: "f".into(),
                cell_index: project.store.next_cell_index("f").await.unwrap(),
                tool: if language == "bash" {
                    "shell"
                } else {
                    language
                }
                .into(),
                language: language.into(),
                source: source.into(),
                stdout: String::new(),
                stderr: String::new(),
                exit_status: "ok".into(),
                wall_s: None,
                files_written: written.clone(),
                files_read: read.iter().map(|path| (*path).to_owned()).collect(),
                env_hash: environment.map(str::to_owned),
            })
            .await
            .unwrap();
        let read: Vec<String> = read.iter().map(|path| (*path).to_owned()).collect();
        let kept = execution_outputs::measure(&project.root, &written, &read);
        execution_outputs::keep(&project.store, id, &kept).await;
    }

    /// Keeps that `id` read `content` in a file it then wrote again.
    async fn read_before(project: &Project, id: &str, path: &str, content: &[u8]) {
        let before = wisp_store::ExecutionFile {
            path: path.into(),
            sha256: sha256(content),
            size_bytes: content.len() as i64,
        };
        project
            .store
            .record_execution_inputs(id, &[before])
            .await
            .unwrap();
    }

    fn sha256(content: &[u8]) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(content))
    }

    async fn item(project: &Project, id: &str) -> PublicationItem {
        project
            .store
            .list_publication_items("draft")
            .await
            .unwrap()
            .into_iter()
            .find(|item| item.id == id)
            .unwrap()
    }

    async fn confirmed(project: &Project, id: &str, point: Value, yes: bool) -> Derivation {
        let point: Point = serde_json::from_value(point).unwrap();
        let all = confirm(&project.store, "draft", id, &point, yes)
            .await
            .unwrap();
        all.into_iter()
            .find(|found| found.item_id == id)
            .unwrap()
            .derivation
    }

    async fn derived(project: &Project, id: &str, args: Value) -> Outcome {
        let item = item(project, id).await;
        derive(
            &project.store,
            "p",
            &project.root,
            &item,
            Notes::from_args(&args).unwrap(),
        )
        .await
        .unwrap()
    }

    fn found(outcome: &Outcome) -> Vec<(GapCode, &str)> {
        outcome
            .derivation
            .gaps
            .iter()
            .map(|gap| (gap.code, gap.subject.as_str()))
            .collect()
    }

    #[test]
    fn a_file_is_named_by_its_path_or_its_name_and_by_nothing_longer() {
        assert!(mentions(
            "pd.read_csv('data/counts.csv')",
            "data/counts.csv"
        ));
        assert!(mentions("open(r'data\\counts.csv')", "data/counts.csv"));
        assert!(mentions("join(folder, \"counts.csv\")", "data/counts.csv"));
        assert!(!mentions("read('data/counts.csv.gz')", "data/counts.csv"));
        assert!(!mentions("read('mydata/allcounts.csv')", "data/counts.csv"));
        assert!(!mentions("counts = 3", "data/counts"));
        assert!(!mentions("anything", ""));
    }

    #[test]
    fn the_level_follows_from_the_steps_and_gaps_alone() {
        let target = vec![Target {
            version_id: "v".into(),
            path: "figures/a.png".into(),
            sha256: None,
        }];
        let step = |proof| Step {
            produces: "figures/a.png".into(),
            proof,
            execution_id: None,
            run_id: None,
            made_by: None,
            does: String::new(),
            reads: Vec::new(),
            takes: Vec::new(),
            memory: false,
        };
        let gap = |by| Gap {
            code: GapCode::OpenPoint,
            subject: "x".into(),
            by,
            confirmed_at: None,
        };
        assert_eq!(grade(&[], &[step(Proof::Verified)], &[], &[]), Level::None);
        assert_eq!(grade(&target, &[], &[], &[]), Level::None);
        assert_eq!(
            grade(&target, &[step(Proof::Asserted)], &[], &[]),
            Level::Stated
        );
        assert_eq!(
            grade(&target, &[step(Proof::Recorded)], &[], &[]),
            Level::Stated
        );
        assert_eq!(
            grade(
                &target,
                &[step(Proof::Verified)],
                &[],
                &[gap(GapBy::Checker)]
            ),
            Level::LastStep
        );
        // What the assistant is unsure of does not lower what is on record.
        assert_eq!(
            grade(
                &target,
                &[step(Proof::Verified)],
                &[],
                &[gap(GapBy::Assistant)]
            ),
            Level::Closed
        );
    }

    #[test]
    fn notes_are_read_from_a_call_and_refused_when_malformed() {
        let notes = Notes::from_args(&json!({
            "steps": [{ "file": "./results\\de.csv", "does": " DESeq2 ", "reads": ["data/counts.csv", "data/counts.csv", "results/de.csv"] }],
            "origins": [{ "path": "data/counts.csv", "what": "GEO GSE1", "repin": true }],
            "open": ["Threshold is not in the code", " "],
        }))
        .unwrap();
        assert_eq!(
            notes.steps.unwrap(),
            [StepNote {
                file: "results/de.csv".into(),
                does: "DESeq2".into(),
                reads: vec!["data/counts.csv".into()],
                no_inputs: None,
            }]
        );
        let origins = notes.origins.unwrap();
        assert!(origins[0].repin && origins[0].what == "GEO GSE1");
        assert_eq!(notes.open.unwrap(), ["Threshold is not in the code"]);
        // A part left out stays as it was stated before.
        assert_eq!(Notes::from_args(&json!({})).unwrap(), Notes::default());
        for refused in [
            json!({ "steps": "plot" }),
            json!({ "steps": [{ "does": "plot" }] }),
            json!({ "steps": [{ "file": "a.png" }, { "file": "a.png" }] }),
            json!({ "steps": [{ "file": "a.png", "no_inputs": " " }] }),
            json!({ "steps": [{ "file": "a.png", "no_inputs": true }] }),
            json!({ "steps": [{ "file": "a.png", "no_inputs": "Drawn", "reads": ["a.csv"] }] }),
            json!({ "origins": [{ "path": "data/counts.csv" }] }),
            json!({ "open": [3] }),
        ] {
            assert!(Notes::from_args(&refused).is_err(), "{refused}");
        }
    }

    #[tokio::test]
    async fn what_the_researcher_confirms_stays_until_the_claim_changes() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        execute(
            &project,
            "plot",
            "plot('data/counts.csv')",
            &["data/counts.csv"],
            &[("figures/volcano.png", b"png")],
        )
        .await;
        let figure = project
            .place(&["figures/volcano.png"], Place::default())
            .await;
        let stated = json!({
            "origins": [{ "path": "data/counts.csv", "what": "From the core" }],
            "open": ["Is 0.05 the threshold?"],
        });
        let first = derived(&project, &figure, stated.clone()).await;
        assert_eq!(confirmed_of(&first.derivation), (0, 2));
        let report = first.report();
        assert_eq!(
            report["starting_points"][0]["confirmed_by_researcher"],
            false
        );
        assert_eq!(report["open_points"], json!(["Is 0.05 the threshold?"]));

        let premise = json!({
            "point": "premise", "path": "data/counts.csv", "kind": "data",
            "sha256": first.derivation.premises[0].sha256,
        });
        let open = json!({ "point": "open_point", "subject": "Is 0.05 the threshold?" });
        confirmed(&project, &figure, premise.clone(), true).await;
        let both = confirmed(&project, &figure, open.clone(), true).await;
        assert_eq!(confirmed_of(&both), (2, 2));
        // The level is the checker's, and stays.
        assert_eq!(both.level, first.derivation.level);
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        assert!(summary(&item(&project, &figure).await, &bindings)
            .unwrap()
            .ends_with("the researcher confirmed 2 of 2 starting and open points"));

        // A check keeps both, and the assistant is told whose they are.
        let again = derived(&project, &figure, json!({})).await;
        assert_eq!(confirmed_of(&again.derivation), (2, 2));
        let report = again.report();
        assert_eq!(
            report["starting_points"][0]["confirmed_by_researcher"],
            true
        );
        assert_eq!(report["open_points"], json!([]));
        assert_eq!(
            report["open_points_confirmed_by_researcher"],
            json!(["Is 0.05 the threshold?"])
        );

        // The assistant raises something else: what the researcher confirmed
        // is still listed, and the new point is not confirmed.
        let other = derived(&project, &figure, json!({ "open": ["n per group?"] })).await;
        let raised: Vec<(&str, bool)> = other
            .derivation
            .gaps
            .iter()
            .filter(|gap| gap.by == GapBy::Assistant)
            .map(|gap| (gap.subject.as_str(), gap.confirmed_at.is_some()))
            .collect();
        assert_eq!(
            raised,
            [("n per group?", false), ("Is 0.05 the threshold?", true)]
        );

        // Another statement of where the data came from is another claim.
        let reworded = derived(
            &project,
            &figure,
            json!({ "origins": [{ "path": "data/counts.csv", "what": "From GEO" }] }),
        )
        .await;
        assert_eq!(reworded.derivation.premises[0].confirmed_at, None);
        assert_eq!(confirmed_of(&reworded.derivation), (1, 3));

        // Taken back, and a point the derivation does not have.
        let back = confirmed(&project, &figure, open, false).await;
        assert_eq!(confirmed_of(&back), (0, 3));
        let gone: Point =
            serde_json::from_value(json!({ "point": "open_point", "subject": "Never raised" }))
                .unwrap();
        let error = confirm(&project.store, "draft", &figure, &gone, true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no longer has that point"));
        // With other content the starting point is not the one that is shown.
        let stale: Point = serde_json::from_value(json!({
            "point": "premise", "path": "data/counts.csv", "kind": "data", "sha256": "0000",
        }))
        .unwrap();
        assert!(confirm(&project.store, "draft", &figure, &stale, true)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_confirmation_made_while_a_check_ran_is_not_lost() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        execute(
            &project,
            "plot",
            "plot('data/counts.csv')",
            &["data/counts.csv"],
            &[("figures/volcano.png", b"png")],
        )
        .await;
        let figure = project
            .place(&["figures/volcano.png"], Place::default())
            .await;
        let stated = json!({ "origins": [{ "path": "data/counts.csv", "what": "From the core" }] });
        let first = derived(&project, &figure, stated).await;
        // The check starts from the item as it was read before.
        let before = item(&project, &figure).await;
        confirmed(
            &project,
            &figure,
            json!({
                "point": "premise", "path": "data/counts.csv", "kind": "data",
                "sha256": first.derivation.premises[0].sha256,
            }),
            true,
        )
        .await;
        let checked = derive(
            &project.store,
            "p",
            &project.root,
            &before,
            Notes::default(),
        )
        .await
        .unwrap();
        assert!(checked.derivation.premises[0].confirmed_at.is_some());
        let kept = read(&item(&project, &figure).await).unwrap();
        assert!(kept.premises[0].confirmed_at.is_some());
    }

    #[tokio::test]
    async fn a_chain_closes_once_its_starting_data_is_declared() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        execute(
            &project,
            "fit",
            "fit('data/counts.csv')",
            &["data/counts.csv"],
            &[("results/de.csv", b"gene,lfc\nA,2\n")],
        )
        .await;
        execute(
            &project,
            "plot",
            "plot('results/de.csv')",
            &["results/de.csv"],
            &[("figures/volcano.png", b"png")],
        )
        .await;
        let figure = project
            .place(&["figures/volcano.png"], Place::default())
            .await;

        let first = derived(&project, &figure, json!({})).await;
        assert_eq!(first.derivation.level, Level::LastStep);
        assert_eq!(
            found(&first),
            [(GapCode::InputUnexplained, "data/counts.csv")]
        );
        let steps: Vec<(&str, Proof)> = first
            .derivation
            .steps
            .iter()
            .map(|step| (step.produces.as_str(), step.proof))
            .collect();
        // From the paper's file backwards.
        assert_eq!(
            steps,
            [
                ("figures/volcano.png", Proof::Verified),
                ("results/de.csv", Proof::Verified),
            ]
        );
        assert_eq!(first.derivation.steps[1].reads, ["data/counts.csv"]);

        let closed = derived(
            &project,
            &figure,
            json!({
                "steps": [{ "file": "results/de.csv", "does": "Differential expression" }],
                "origins": [
                    { "path": "data/counts.csv", "what": "Counts from the sequencing core" },
                    { "path": "data/unused.csv", "what": "Not read by anything" },
                ],
                "open": ["The 0.05 threshold is only in the figure title"],
            }),
        )
        .await;
        assert_eq!(closed.derivation.level, Level::Closed);
        assert_eq!(closed.unused_origins, ["data/unused.csv"]);
        assert_eq!(
            found(&closed),
            [(
                GapCode::OpenPoint,
                "The 0.05 threshold is only in the figure title"
            )]
        );
        assert_eq!(closed.derivation.steps[1].does, "Differential expression");
        let premise = &closed.derivation.premises[0];
        assert_eq!(
            (premise.path.as_str(), premise.kind),
            ("data/counts.csv", PremiseKind::Data)
        );
        assert!(premise.sha256.is_some());

        // It is kept with the figure, and what was said stays for the next check.
        let kept = read(&item(&project, &figure).await).unwrap();
        assert_eq!(kept, closed.derivation);
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        assert!(!is_stale(&kept, &figure, &bindings));
        assert_eq!(
            summary(&item(&project, &figure).await, &bindings).as_deref(),
            Some("closed, 0 gaps")
        );

        // The record of the step that read the data holds what it read, so
        // a later change does not unmake how this figure came about. The
        // page says apart that the figure may need redoing.
        project.write("data/counts.csv", b"gene,n\nA,9\n");
        let later = derived(&project, &figure, json!({})).await;
        assert_eq!(later.derivation.level, Level::Closed);
        assert_eq!(later.derivation.steps[1].does, "Differential expression");
        assert_eq!(later.derivation.premises[0].sha256, premise.sha256);
    }

    #[tokio::test]
    async fn a_chain_closes_only_in_an_environment_that_is_really_on_record() {
        let origins = json!({
            "origins": [{ "path": "data/counts.csv", "what": "From the core" }],
        });
        let reported = wisp_tools::RuntimeEnvironment {
            language: "r".into(),
            version: "4.5.1".into(),
            ..Default::default()
        };
        for (language, environment, level) in [
            ("r", Some(&reported), Level::Closed),
            ("r", None, Level::LastStep),
            // Records from before named the app's own Python for a command.
            ("bash", Some(&reported), Level::LastStep),
        ] {
            let project = Project::new().await;
            project.write("data/counts.csv", b"gene,n\nA,1\n");
            let hash = execution_outputs::keep_environment(&project.store, environment).await;
            assert_eq!(hash.is_some(), environment.is_some());
            execute_in(
                &project,
                "plot",
                (language, hash.as_deref()),
                "plot data/counts.csv",
                &["data/counts.csv"],
                &[("figures/a.png", b"png")],
            )
            .await;
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let outcome = derived(&project, &figure, origins.clone()).await;
            assert_eq!(outcome.derivation.level, level, "{language}");
            let gaps: &[(GapCode, &str)] = if level == Level::Closed {
                &[]
            } else {
                &[(GapCode::EnvironmentMissing, "figures/a.png")]
            };
            assert_eq!(found(&outcome), gaps, "{language}");
        }
    }

    /// What a run leaves when one of its outputs is harvested.
    async fn run_output(
        project: &Project,
        environment: Value,
        path: &str,
        checksum: Option<String>,
    ) {
        let mut run = wisp_store::RunRecord::new("run", "p", "local", "Fit", "command");
        run.command = Some("python plot.py".into());
        run.env_snapshot_json = environment.to_string();
        project.store.create_run(&run).await.unwrap();
        let hash = project
            .store
            .record_run_environment_snapshot("run", Some("local"), &environment)
            .await
            .unwrap();
        project
            .store
            .save_run_code_snapshot(&wisp_store::RunCodeSnapshot {
                id: "run-code".into(),
                run_id: "run".into(),
                source_kind: "command".into(),
                source_path: None,
                source_text: "python plot.py".into(),
                checksum: "c".repeat(64),
                storage_path: None,
                git_commit: None,
                dirty_patch: None,
                created_at: 1,
            })
            .await
            .unwrap();
        project
            .store
            .save_artifact_version(&wisp_store::ArtifactVersionDraft {
                version_id: None,
                artifact_id: logical_artifact_id("p", &format!("path:{path}")),
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: path.rsplit('/').next().unwrap().into(),
                content_type: "file".into(),
                storage_path: path.into(),
                logical_key: Some(format!("path:{path}")),
                size_bytes: Some(3),
                checksum,
                producing_run_id: Some("run".into()),
                env_snapshot_hash: Some(hash),
                materialization: wisp_store::ArtifactMaterialization::Snapshot,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_chain_through_a_run_closes_only_with_its_interpreter_and_packages() {
        let mut context = wisp_store::ExecutionContext::new("local", "Local").unwrap();
        // The context's own interpreter, whatever the command started.
        context.capabilities_json = r#"{"python_version":"Python 3.12.2"}"#.into();
        let settings = crate::run_context::run_environment_snapshot(&context);
        let reported = serde_json::to_value(wisp_tools::RuntimeEnvironment {
            language: "python".into(),
            version: "3.12.2".into(),
            ..Default::default()
        })
        .unwrap();
        // What the interpreters of the job said, kept beside its settings.
        let told = |unreported: Value| {
            let mut snapshot = settings.clone();
            snapshot["interpreters"] = json!({
                "complete": true, "unreported": unreported, "reports": [reported.clone()],
            });
            snapshot
        };
        for (environment, level) in [
            (settings.clone(), Level::LastStep),
            (reported.clone(), Level::Closed),
            (told(json!([])), Level::Closed),
            // The job started R as well, and R left no report.
            (told(json!(["r"])), Level::LastStep),
        ] {
            let project = Project::new().await;
            project.write("figures/a.png", b"png");
            let (checksum, _) = hash_file(&project.root.join("figures/a.png"), 3)
                .unwrap()
                .unwrap();
            run_output(&project, environment, "figures/a.png", Some(checksum)).await;
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let outcome = derived(&project, &figure, json!({})).await;
            assert_eq!(outcome.derivation.level, level);
            assert_eq!(outcome.derivation.steps[0].run_id.as_deref(), Some("run"));
            let gaps: &[(GapCode, &str)] = if level == Level::Closed {
                &[]
            } else {
                &[(GapCode::EnvironmentMissing, "figures/a.png")]
            };
            assert_eq!(found(&outcome), gaps);
        }
    }

    #[tokio::test]
    async fn what_a_run_left_without_a_checksum_is_not_verified() {
        let project = Project::new().await;
        let reported = json!({ "language": "r", "version": "4.5.1", "packages": [] });
        run_output(&project, reported, "results/fit.rds", None).await;
        execute(
            &project,
            "plot",
            "plot(readRDS('results/fit.rds'))",
            &["results/fit.rds"],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let outcome = derived(&project, &figure, json!({})).await;
        assert_eq!(outcome.derivation.level, Level::LastStep);
        assert_eq!(outcome.derivation.steps[1].proof, Proof::Recorded);
        assert_eq!(
            found(&outcome),
            [(GapCode::ContentNotKept, "results/fit.rds")]
        );
    }

    /// Keeps what a Python said about itself, for the record of an execution.
    async fn python(project: &Project, version: &str, packages: &[(&str, &str)]) -> Option<String> {
        let reported = wisp_tools::RuntimeEnvironment {
            language: "python".into(),
            version: version.into(),
            platform: "linux-x86_64".into(),
            packages: packages
                .iter()
                .map(|(name, version)| wisp_tools::RuntimePackage {
                    name: (*name).into(),
                    version: (*version).into(),
                })
                .collect(),
        };
        execution_outputs::keep_environment(&project.store, Some(&reported)).await
    }

    #[tokio::test]
    async fn steps_in_another_environment_are_told_and_the_chain_stays_closed() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        let before = python(
            &project,
            "3.11.6",
            &[("numpy", "1.24.4"), ("scanpy", "1.9.6")],
        )
        .await;
        let after = python(
            &project,
            "3.11.6",
            &[
                ("numpy", "1.24.4"),
                ("scanpy", "1.10.1"),
                ("seaborn", "0.13.0"),
            ],
        )
        .await;
        execute_in(
            &project,
            "cluster",
            ("python", before.as_deref()),
            "import scanpy as sc\nsc.read_csv('data/counts.csv').write('results/cells.h5ad')",
            &["data/counts.csv"],
            &[("results/cells.h5ad", b"cells")],
        )
        .await;
        execute_in(
            &project,
            "plot",
            ("python", after.as_deref()),
            "import scanpy as sc\nsc.pl.umap(sc.read_h5ad('results/cells.h5ad'))",
            &["results/cells.h5ad"],
            &[("figures/a.png", b"png"), ("figures/a.pdf", b"pdf")],
        )
        .await;
        let figure = project
            .place(&["figures/a.png", "figures/a.pdf"], Place::default())
            .await;
        let origins = json!({
            "origins": [{ "path": "data/counts.csv", "what": "From the core" }],
        });
        let outcome = derived(&project, &figure, origins.clone()).await;
        // Nothing is missing on record: what differs is told beside the level.
        assert_eq!(outcome.derivation.level, Level::Closed);
        assert_eq!(found(&outcome), []);
        let changes = outcome.derivation.environments.clone().unwrap();
        // The two formats of the figure were added in the same instant, and
        // either may come first.
        let ran: Vec<Vec<&str>> = changes
            .environments
            .iter()
            .map(|environment| {
                let mut steps: Vec<&str> = environment.steps.iter().map(String::as_str).collect();
                steps.sort_unstable();
                steps
            })
            .collect();
        assert_eq!(
            ran,
            [
                vec!["figures/a.pdf", "figures/a.png"],
                vec!["results/cells.h5ad"]
            ]
        );
        // seaborn was only there for the later step.
        let differs: Vec<String> = changes
            .differences
            .iter()
            .map(EnvironmentChanges::told)
            .collect();
        assert_eq!(differs, ["python scanpy 1.10.1 / 1.9.6"]);
        let report = outcome.report();
        assert_eq!(report["level"], "closed");
        assert_eq!(report["environments"]["differs"], json!(differs));
        assert_eq!(
            report["environments"]["ran_in"][1]["steps"],
            json!(["results/cells.h5ad"])
        );
        // It is kept with the figure, and told where the paper's items are listed.
        let kept = item(&project, &figure).await;
        assert_eq!(read(&kept).unwrap().environments, Some(changes));
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        assert_eq!(
            summary(&kept, &bindings).as_deref(),
            Some("closed, 0 gaps, its steps ran in more than one environment")
        );

        // Once the first step is made again in the environment of the second,
        // the next check has nothing to tell.
        execute_in(
            &project,
            "cluster-again",
            ("python", after.as_deref()),
            "import scanpy as sc\nsc.read_csv('data/counts.csv').write('results/cells.h5ad')",
            &["data/counts.csv"],
            &[("results/cells.h5ad", b"cells again")],
        )
        .await;
        execute_in(
            &project,
            "plot-again",
            ("python", after.as_deref()),
            "import scanpy as sc\nsc.pl.umap(sc.read_h5ad('results/cells.h5ad'))",
            &["results/cells.h5ad"],
            &[("figures/b.png", b"png again")],
        )
        .await;
        let again = project.place(&["figures/b.png"], Place::default()).await;
        let outcome = derived(&project, &again, origins).await;
        assert_eq!(outcome.derivation.level, Level::Closed);
        assert_eq!(outcome.derivation.environments, None);
        assert_eq!(outcome.report()["environments"], Value::Null);
        let kept = serde_json::to_value(&outcome.derivation).unwrap();
        assert!(kept.get("environments").is_none());
    }

    #[tokio::test]
    async fn a_run_and_a_session_are_compared_by_what_their_interpreters_said() {
        let project = Project::new().await;
        // The job's Python reported itself; the settings beside it name the
        // context's own, which nobody knows to have run.
        let environment = json!({
            "python_version": "Python 3.12.2",
            "interpreters": {
                "complete": true,
                "unreported": [],
                "reports": [{
                    "language": "python", "version": "3.10.12", "platform": "linux-x86_64",
                    "executable": "/env/bin/python",
                    "packages": [{ "name": "numpy", "version": "1.24.4" }],
                }],
            },
        });
        project.write("results/fit.csv", b"fit");
        let (checksum, _) = hash_file(&project.root.join("results/fit.csv"), 3)
            .unwrap()
            .unwrap();
        run_output(&project, environment, "results/fit.csv", Some(checksum)).await;
        let session = python(&project, "3.12.2", &[("numpy", "1.24.4")]).await;
        // A command has no environment, whatever an older record names for it.
        execute_in(
            &project,
            "copy",
            ("bash", session.as_deref()),
            "cp results/fit.csv results/copy.csv",
            &["results/fit.csv"],
            &[("results/copy.csv", b"fit")],
        )
        .await;
        execute_in(
            &project,
            "plot",
            ("python", session.as_deref()),
            "plot('results/copy.csv')",
            &["results/copy.csv"],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let outcome = derived(&project, &figure, json!({})).await;
        assert_eq!(
            found(&outcome),
            [(GapCode::EnvironmentMissing, "results/copy.csv")]
        );
        let changes = outcome.derivation.environments.unwrap();
        assert_eq!(
            changes
                .environments
                .iter()
                .map(|environment| (environment.version.as_str(), environment.steps.clone()))
                .collect::<Vec<_>>(),
            [
                ("3.12.2", vec!["figures/a.png".to_owned()]),
                ("3.10.12", vec!["results/fit.csv".to_owned()]),
            ]
        );
        assert_eq!(
            changes
                .differences
                .iter()
                .map(EnvironmentChanges::told)
                .collect::<Vec<_>>(),
            ["python 3.12.2 / 3.10.12"]
        );
    }

    #[tokio::test]
    async fn an_environment_named_by_its_hash_alone_is_not_compared() {
        // Records whose environment was not kept with what it held.
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        execute_in(
            &project,
            "table",
            ("python", Some("one")),
            "read('data/counts.csv')",
            &["data/counts.csv"],
            &[("results/de.csv", b"de")],
        )
        .await;
        execute_in(
            &project,
            "plot",
            ("python", Some("another")),
            "plot('results/de.csv')",
            &["results/de.csv"],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let outcome = derived(&project, &figure, json!({})).await;
        assert_eq!(outcome.derivation.steps.len(), 2);
        assert_eq!(outcome.derivation.environments, None);
    }

    #[tokio::test]
    async fn a_figure_of_a_saved_script_closes_like_one_of_inline_code() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        project.write(
            "plot.R",
            b"x <- read.csv('data/counts.csv')\npng('figures/a.png')",
        );
        let source = wisp_core::provenance::CallSource::of(
            &project.root,
            "r",
            &json!({ "script_path": "plot.R" }),
        );
        let capture = wisp_core::provenance::Capture::begin(&project.root, Some("f"), source).await;
        project.write("figures/a.png", b"png");
        let record = capture.finish("r", "", true, &[]).await.unwrap();
        let read: Vec<&str> = record.files_read.iter().map(String::as_str).collect();
        execute_in(
            &project,
            "plot",
            ("r", Some("environment")),
            &record.source,
            &read,
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let first = derived(&project, &figure, json!({})).await;
        assert_eq!(
            found(&first),
            [(GapCode::InputUnexplained, "data/counts.csv")]
        );
        let origins = json!({
            "origins": [{ "path": "data/counts.csv", "what": "From the core" }],
        });
        let closed = derived(&project, &figure, origins).await;
        assert_eq!(closed.derivation.level, Level::Closed);
    }

    #[tokio::test]
    async fn a_chain_closes_through_a_file_that_is_no_figure_or_table() {
        // The same steps, with a model that is small enough to be hashed and
        // with one that is not.
        for too_large in [false, true] {
            let project = Project::new().await;
            project.write("data/counts.csv", b"gene,n\nA,1\n");
            project.write("results/fit.rds", b"model");
            if too_large {
                // Takes no space on disk.
                std::fs::File::create(project.root.join("results/fit.rds"))
                    .unwrap()
                    .set_len(64 * 1024 * 1024 + 1)
                    .unwrap();
            }
            record(
                &project,
                "fit",
                ("r", Some("environment")),
                "saveRDS(fit(read.csv('data/counts.csv')), 'results/fit.rds')",
                &["data/counts.csv"],
                &["results/fit.rds"],
            )
            .await;
            execute(
                &project,
                "plot",
                "plot(readRDS('results/fit.rds'))",
                &["results/fit.rds"],
                &[("figures/a.png", b"png")],
            )
            .await;
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let origins = json!({
                "origins": [{ "path": "data/counts.csv", "what": "From the core" }],
            });
            let outcome = derived(&project, &figure, origins).await;
            let model = &outcome.derivation.steps[1];
            assert_eq!(model.produces, "results/fit.rds");
            if too_large {
                assert_eq!(outcome.derivation.level, Level::LastStep);
                assert_eq!(model.proof, Proof::Recorded);
                assert_eq!(
                    found(&outcome),
                    [(GapCode::ContentNotKept, "results/fit.rds")]
                );
            } else {
                assert_eq!(outcome.derivation.level, Level::Closed);
                assert_eq!(model.proof, Proof::Verified);
                assert_eq!(found(&outcome), []);
            }
        }
    }

    #[tokio::test]
    async fn a_script_the_assistant_wrote_is_a_step_until_it_is_edited_by_hand() {
        for edited in [false, true] {
            let project = Project::new().await;
            execute_in(
                &project,
                "write",
                ("text", None),
                "plot.R",
                &[],
                &[("plot.R", b"png('figures/a.png')")],
            )
            .await;
            if edited {
                project.write("plot.R", b"png('figures/a.png', 800)");
            }
            project.write("data/counts.csv", b"gene,n\nA,1\n");
            execute(
                &project,
                "plot",
                "png('figures/a.png')",
                &["plot.R", "data/counts.csv"],
                &[("figures/a.png", b"png")],
            )
            .await;
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let origins = json!({
                "origins": [{ "path": "data/counts.csv", "what": "From the core" }],
            });
            let outcome = derived(&project, &figure, origins).await;
            let gaps: &[(GapCode, &str)] = if edited {
                &[(GapCode::ChangedAfterCode, "plot.R")]
            } else {
                &[]
            };
            assert_eq!(found(&outcome), gaps);
        }
    }

    #[tokio::test]
    async fn a_file_changed_between_two_steps_breaks_the_chain_there() {
        let project = Project::new().await;
        execute(
            &project,
            "fit",
            "fit()",
            &[],
            &[("results/de.csv", b"gene,lfc\nA,2\n")],
        )
        .await;
        // Edited by hand before it was plotted.
        project.write("results/de.csv", b"gene,lfc\nA,5\n");
        execute(
            &project,
            "plot",
            "plot('results/de.csv')",
            &["results/de.csv"],
            &[("figures/volcano.png", b"png")],
        )
        .await;
        let figure = project
            .place(&["figures/volcano.png"], Place::default())
            .await;

        let simulated = json!({
            "steps": [{ "file": "results/de.csv", "no_inputs": "Simulated with seed 1" }],
        });
        let outcome = derived(&project, &figure, simulated).await;
        assert_eq!(outcome.derivation.level, Level::LastStep);
        assert_eq!(
            found(&outcome),
            [(GapCode::ChangedAfterCode, "results/de.csv")]
        );
        // The step is named, but it did not make what was plotted.
        assert_eq!(outcome.derivation.steps[1].proof, Proof::Recorded);
    }

    #[tokio::test]
    async fn a_file_nothing_made_is_a_gap_until_a_step_is_stated_and_then_only_stated() {
        let project = Project::new().await;
        project.write("figures/scheme.png", b"drawn");
        let figure = project
            .place(&["figures/scheme.png"], Place::default())
            .await;

        let none = derived(&project, &figure, json!({})).await;
        assert_eq!(none.derivation.level, Level::None);
        assert_eq!(found(&none), [(GapCode::StepMissing, "figures/scheme.png")]);

        let stated = derived(
            &project,
            &figure,
            json!({ "steps": [{
                "file": "figures/scheme.png",
                "does": "Drawn by hand from the layout",
                "reads": ["data/layout.csv"],
            }]}),
        )
        .await;
        assert_eq!(stated.derivation.level, Level::Stated);
        assert_eq!(
            found(&stated),
            [
                (GapCode::StepAsserted, "figures/scheme.png"),
                (GapCode::InputUnexplained, "data/layout.csv"),
            ]
        );
        assert_eq!(stated.derivation.steps[0].proof, Proof::Asserted);
        let report = stated.report();
        assert_eq!(report["level"], "stated");
        assert_eq!(report["gaps"][0]["code"], "step_asserted");
        assert_eq!(report["steps"][0]["backed"], "asserted");
    }

    #[tokio::test]
    async fn a_file_edited_after_its_code_ran_is_told_apart_from_one_never_recorded() {
        let project = Project::new().await;
        execute(
            &project,
            "plot",
            "plot()",
            &[],
            &[("figures/a.png", b"as drawn")],
        )
        .await;
        // Retouched by hand afterwards.
        project.write("figures/a.png", b"retouched");
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let outcome = derived(&project, &figure, json!({})).await;
        assert_eq!(outcome.derivation.level, Level::None);
        assert_eq!(
            found(&outcome),
            [
                (GapCode::ChangedAfterCode, "figures/a.png"),
                (GapCode::StepMissing, "figures/a.png"),
            ]
        );
    }

    #[tokio::test]
    async fn what_a_script_read_has_to_be_stated_and_is_checked_against_the_script() {
        let project = Project::new().await;
        project.write(
            "scripts/plot.py",
            b"df = read('data/counts.csv')\ndf.plot()\n",
        );
        project.write("data/counts.csv", b"gene,n\n");
        // Its environment was not recorded either.
        project
            .execute(
                "run",
                "python scripts/plot.py",
                &["scripts/plot.py"],
                &[("figures/a.png", b"png")],
            )
            .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let unknown = derived(&project, &figure, json!({})).await;
        assert_eq!(unknown.derivation.level, Level::LastStep);
        assert_eq!(
            found(&unknown),
            [
                (GapCode::EnvironmentMissing, "figures/a.png"),
                (GapCode::ScriptInputsUnknown, "scripts/plot.py"),
            ]
        );
        // A script of the project is a starting point nobody has to declare.
        assert_eq!(
            unknown
                .derivation
                .premises
                .iter()
                .map(|premise| (premise.path.as_str(), premise.kind))
                .collect::<Vec<_>>(),
            [("scripts/plot.py", PremiseKind::Code)]
        );

        let stated = derived(
            &project,
            &figure,
            json!({
                "steps": [{
                    "file": "figures/a.png",
                    "does": "Plots the counts",
                    "reads": ["data/counts.csv", "data/other.csv"],
                }],
                "origins": [{ "path": "data/counts.csv", "what": "From the core facility" }],
            }),
        )
        .await;
        // The script names one of the two files it is said to read.
        assert_eq!(
            found(&stated),
            [
                (GapCode::EnvironmentMissing, "figures/a.png"),
                (GapCode::ReadUnconfirmed, "data/other.csv"),
                (GapCode::InputUnexplained, "data/other.csv"),
            ]
        );
        assert_eq!(
            stated.derivation.steps[0].reads,
            ["scripts/plot.py", "data/counts.csv", "data/other.csv"]
        );

        // What a script read is not on record, so the declared file is held
        // at the content it had when it was declared.
        let declared = |outcome: &Outcome| {
            outcome
                .derivation
                .premises
                .iter()
                .find(|premise| premise.path == "data/counts.csv")
                .and_then(|premise| premise.sha256.clone())
        };
        let pinned = declared(&stated);
        assert!(pinned.is_some());
        project.write("data/counts.csv", b"gene,n\nA,9\n");
        let drifted = derived(&project, &figure, json!({})).await;
        assert!(found(&drifted).contains(&(GapCode::PremiseChanged, "data/counts.csv")));
        assert_eq!(declared(&drifted), pinned);
        assert_eq!(drifted.derivation.steps[0].does, "Plots the counts");

        let accepted = derived(
            &project,
            &figure,
            json!({ "origins": [
                { "path": "data/counts.csv", "what": "From the core facility, corrected", "repin": true },
            ]}),
        )
        .await;
        assert!(!found(&accepted)
            .iter()
            .any(|(code, _)| *code == GapCode::PremiseChanged));
        assert_ne!(declared(&accepted), pinned);
    }

    #[tokio::test]
    async fn data_a_script_is_recorded_to_open_needs_no_statement() {
        let project = Project::new().await;
        project.write("scripts/plot.py", b"df = read('data/counts.csv')\n");
        project.write("data/counts.csv", b"gene,n\n");
        // The record names the data the script opens beside the script.
        execute(
            &project,
            "run",
            "python scripts/plot.py",
            &["scripts/plot.py", "data/counts.csv"],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let outcome = derived(&project, &figure, json!({})).await;
        assert_eq!(
            found(&outcome),
            [(GapCode::InputUnexplained, "data/counts.csv")]
        );

        let closed = derived(
            &project,
            &figure,
            json!({ "origins": [{ "path": "data/counts.csv", "what": "From the core facility" }] }),
        )
        .await;
        assert_eq!(closed.derivation.level, Level::Closed);
        let premises: Vec<(&str, PremiseKind, bool)> = closed
            .derivation
            .premises
            .iter()
            .map(|premise| {
                (
                    premise.path.as_str(),
                    premise.kind,
                    premise.sha256.is_some(),
                )
            })
            .collect();
        // Both are held at the content the step is recorded to have read.
        assert_eq!(
            premises,
            [
                ("scripts/plot.py", PremiseKind::Code, true),
                ("data/counts.csv", PremiseKind::Data, true),
            ]
        );
    }

    /// Runs `source` in the Python session as a conversation does. False when
    /// the call left nothing to record.
    async fn call_session(
        project: &Project,
        id: &str,
        source: &str,
        files: &[(&str, &[u8])],
    ) -> bool {
        call_session_reading(project, id, source, files, &[]).await
    }

    /// As [`call_session`], with the files the session says it opened.
    async fn call_session_reading(
        project: &Project,
        id: &str,
        source: &str,
        files: &[(&str, &[u8])],
        opened: &[&str],
    ) -> bool {
        let source = wisp_core::provenance::CallSource::of(
            &project.root,
            "python",
            &json!({ "code": source }),
        );
        let capture = wisp_core::provenance::Capture::begin(&project.root, Some("f"), source)
            .await
            .read_as_reported(opened.iter().map(|path| (*path).to_owned()).collect());
        for (path, content) in files {
            project.write(path, content);
        }
        // The session reports what it wrote, whatever the clock of the disk.
        let reported: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let Some(record) = capture.finish("python", "", true, &reported).await else {
            return false;
        };
        let read: Vec<&str> = record.files_read.iter().map(String::as_str).collect();
        let written: Vec<&str> = record.files_written.iter().map(String::as_str).collect();
        let language = ("python", Some("environment"));
        self::record(project, id, language, &record.source, &read, &written).await;
        let kept = execution_outputs::measure_in_background(
            &project.root,
            &record.files_written,
            &record.files_read,
            &record.files_before,
        )
        .await;
        execution_outputs::keep(&project.store, id, &kept).await;
        true
    }

    /// The code puts the path together from a listing of a folder, so it
    /// names no file. What the session says it opened is the input then.
    #[tokio::test]
    async fn a_file_the_session_opened_is_an_input_though_the_code_does_not_name_it() {
        let draw = "frames = [pd.read_csv(p) for p in sorted(Path('data').glob('*.csv'))]\n\
                    pd.concat(frames).plot().figure.savefig('figures/a.png')";
        let origins = json!([{ "path": "data/counts.csv", "what": "From the core" }]);
        for opened in [&[][..], &["data/counts.csv"][..]] {
            let project = Project::new().await;
            project.write("data/counts.csv", b"gene,n\nA,1\n");
            let figure = [("figures/a.png", &b"png"[..])];
            assert!(call_session_reading(&project, "draw", draw, &figure, opened).await);
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let outcome = derived(&project, &figure, json!({ "origins": origins })).await;
            if opened.is_empty() {
                assert_eq!(outcome.derivation.level, Level::LastStep);
                assert_eq!(
                    found(&outcome),
                    [(GapCode::InputsUnrecorded, "figures/a.png")]
                );
                continue;
            }
            assert_eq!(found(&outcome), []);
            assert_eq!(outcome.derivation.level, Level::Closed);
            let data: Vec<_> = outcome
                .derivation
                .premises
                .iter()
                .filter(|premise| premise.kind == PremiseKind::Data)
                .map(|premise| (premise.path.as_str(), premise.sha256.is_some()))
                .collect();
            assert_eq!(data, [("data/counts.csv", true)]);
        }
    }

    #[tokio::test]
    async fn data_from_the_memory_of_the_session_leaves_the_chain_open() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        let load = "df = pd.read_csv('data/counts.csv')";
        let draw = "df.plot().figure.savefig('figures/a.png')";
        assert!(!call_session(&project, "load", load, &[]).await);
        assert!(call_session(&project, "draw", draw, &[("figures/a.png", b"png")]).await);
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let origins = json!([{ "path": "data/counts.csv", "what": "From the core" }]);
        let outcome = derived(&project, &figure, json!({ "origins": origins })).await;
        assert_eq!(outcome.derivation.level, Level::LastStep);
        assert_eq!(
            found(&outcome),
            [(GapCode::InputsUnrecorded, "figures/a.png")]
        );
        assert_eq!(outcome.report()["gaps"][0]["code"], "inputs_unrecorded");

        // Saying so does not close it: the code on record never loads the data.
        let stated = derived(
            &project,
            &figure,
            json!({
                "steps": [{ "file": "figures/a.png", "reads": ["data/counts.csv"] }],
                "origins": origins,
            }),
        )
        .await;
        assert_eq!(stated.derivation.level, Level::LastStep);
        assert_eq!(
            found(&stated),
            [(GapCode::ReadUnconfirmed, "data/counts.csv")]
        );

        // One call that loads and draws does.
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        let whole = format!("{load}\n{draw}");
        assert!(call_session(&project, "whole", &whole, &[("figures/a.png", b"png")]).await);
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let closed = derived(&project, &figure, json!({ "origins": origins })).await;
        assert_eq!(closed.derivation.level, Level::Closed);
    }

    /// As `call_session`, for a session that says what each call took from
    /// its memory: the call is on record whether it wrote a file or not.
    async fn call_named(
        project: &Project,
        id: &str,
        source: &str,
        files: &[(&str, &[u8])],
        session: Value,
    ) {
        let source = wisp_core::provenance::CallSource::of(
            &project.root,
            "python",
            &json!({ "code": source }),
        );
        let capture = wisp_core::provenance::Capture::begin(&project.root, Some("f"), source).await;
        for (path, content) in files {
            project.write(path, content);
        }
        let reported: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let record = capture
            .finish_in_session("python", "", true, &reported)
            .await
            .unwrap();
        let read: Vec<&str> = record.files_read.iter().map(String::as_str).collect();
        let written: Vec<&str> = record.files_written.iter().map(String::as_str).collect();
        let language = ("python", Some("environment"));
        self::record(project, id, language, &record.source, &read, &written).await;
        let kept = execution_outputs::measure_in_background(
            &project.root,
            &record.files_written,
            &record.files_read,
            &record.files_before,
        )
        .await;
        execution_outputs::keep(&project.store, id, &kept).await;
        project
            .store
            .record_execution_session(id, &session)
            .await
            .unwrap();
    }

    fn named(call: &str, uses: &[(&str, &[&str])], sets: &[&str]) -> Value {
        json!({
            "call": call, "complete": true, "sets": sets,
            "uses": uses.iter().map(|(name, calls)| json!({
                "name": name, "calls": calls, "complete": true,
            })).collect::<Vec<_>>(),
        })
    }

    const LOAD: &str = "df = pd.read_csv('data/counts.csv')";
    const DRAW_TABLE: &str = "df.plot().figure.savefig('figures/a.png')";

    #[tokio::test]
    async fn a_figure_from_the_sessions_memory_is_followed_to_the_call_that_loaded_the_data() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        call_named(&project, "load", LOAD, &[], named("s:1", &[], &["df"])).await;
        call_named(
            &project,
            "set",
            "factor = 10",
            &[],
            named("s:2", &[], &["factor"]),
        )
        .await;
        // Binds nothing and changes the table in place.
        let scale = named("s:3", &[("df", &["s:1"]), ("factor", &["s:2"])], &[]);
        call_named(&project, "scale", "df['n'] *= factor", &[], scale).await;
        let draw = named("s:4", &[("df", &["s:1", "s:3"])], &[]);
        call_named(
            &project,
            "draw",
            DRAW_TABLE,
            &[("figures/a.png", b"png")],
            draw,
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        // The data still has to be said to come from somewhere.
        let first = derived(&project, &figure, json!({})).await;
        assert_eq!(
            found(&first),
            [(GapCode::InputUnexplained, "data/counts.csv")]
        );

        let origins = json!([{ "path": "data/counts.csv", "what": "From the core" }]);
        let outcome = derived(&project, &figure, json!({ "origins": origins })).await;
        assert_eq!(found(&outcome), []);
        assert_eq!(outcome.derivation.level, Level::Closed);
        let steps: Vec<(&str, Option<&str>, Proof, bool)> = outcome
            .derivation
            .steps
            .iter()
            .map(|step| {
                (
                    step.produces.as_str(),
                    step.execution_id.as_deref(),
                    step.proof,
                    step.memory,
                )
            })
            .collect();
        // The figure, the calls that had the table in hand, and what the one
        // that changed it took besides.
        assert_eq!(
            steps,
            [
                ("figures/a.png", Some("draw"), Proof::Verified, false),
                ("df", Some("load"), Proof::Session, true),
                ("df", Some("scale"), Proof::Session, true),
                ("factor", Some("set"), Proof::Session, true),
            ]
        );
        assert_eq!(outcome.derivation.steps[0].takes, ["df"]);
        assert!(outcome.derivation.steps[0].reads.is_empty());
        assert_eq!(outcome.derivation.steps[1].reads, ["data/counts.csv"]);
        assert_eq!(outcome.derivation.steps[2].takes, ["df", "factor"]);
        // The table is held at what the loading call read.
        let data = &outcome.derivation.premises[0];
        assert_eq!(data.path, "data/counts.csv");
        assert_eq!(
            data.sha256.as_deref(),
            Some(sha256(b"gene,n\nA,1\n").as_str())
        );
        let report = outcome.report();
        assert_eq!(report["steps"][1]["in_session_memory"], true);
        assert_eq!(
            report["steps"][0]["takes_from_session_memory"],
            json!(["df"])
        );

        // Kept and read again, as the paper's page does.
        let kept = read(&item(&project, &figure).await).unwrap();
        assert_eq!(kept.steps, outcome.derivation.steps);
    }

    #[tokio::test]
    async fn an_object_whose_calls_are_not_all_on_record_is_a_gap() {
        let origins = json!([
            { "path": "data/counts.csv", "what": "From the core" },
            { "path": "data/groups.csv", "what": "From the core" },
        ]);
        let draw =
            "df.merge(pd.read_csv('data/groups.csv')).plot().figure.savefig('figures/a.png')";
        // The session named a call that left no record, was started before
        // this was kept, or had the table in more hands than it names. The
        // figure's call read another file, which closed the chain before.
        for session in [
            named("s:4", &[("df", &["s:1", "s:9"])], &[]),
            json!({ "call": "s:4", "complete": true, "sets": [],
                    "uses": [{ "name": "df", "calls": [], "complete": false }] }),
            json!({ "call": "s:4", "complete": true, "sets": [],
                    "uses": [{ "name": "df", "calls": ["s:1"], "complete": false }] }),
        ] {
            let project = Project::new().await;
            project.write("data/counts.csv", b"gene,n\nA,1\n");
            project.write("data/groups.csv", b"gene,group\nA,x\n");
            call_named(&project, "load", LOAD, &[], named("s:1", &[], &["df"])).await;
            call_named(
                &project,
                "draw",
                draw,
                &[("figures/a.png", b"png")],
                session,
            )
            .await;
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let outcome = derived(&project, &figure, json!({ "origins": origins })).await;
            assert_eq!(found(&outcome), [(GapCode::MemoryUnrecorded, "df")]);
            assert_eq!(outcome.derivation.level, Level::LastStep);
            assert_eq!(outcome.report()["gaps"][0]["code"], "memory_unrecorded");
        }

        // A call from before the session said anything is judged as it was:
        // nobody knows that it took the table from memory.
        let project = Project::new().await;
        project.write("data/groups.csv", b"gene,group\nA,x\n");
        assert!(call_session(&project, "draw", draw, &[("figures/a.png", b"png")]).await);
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let outcome = derived(&project, &figure, json!({ "origins": origins })).await;
        assert_eq!(found(&outcome), []);
    }

    const FILTER: &str = "a = ad.read_h5ad('cells.h5ad')\na[a.obs.n > 200].write('cells.h5ad')";
    const ANNOTATE: &str = "a = ad.read_h5ad('cells.h5ad')\n\
                            m = pd.read_csv('markers.csv')\n\
                            annotate(a, m).write('cells.h5ad')";
    const DRAW: &str = "sc.pl.umap(ad.read_h5ad('cells.h5ad'))\nplt.savefig('figures/a.png')";

    fn produced(outcome: &Outcome) -> Vec<(&str, &str, Proof)> {
        outcome
            .derivation
            .steps
            .iter()
            .map(|step| {
                (
                    step.execution_id.as_deref().unwrap_or_default(),
                    step.produces.as_str(),
                    step.proof,
                )
            })
            .collect()
    }

    /// Starting data that came from outside.
    fn from_outside(paths: &[&str]) -> Value {
        let origins: Vec<Value> = paths
            .iter()
            .map(|path| json!({ "path": path, "what": "From the core" }))
            .collect();
        json!({ "origins": origins })
    }

    #[tokio::test]
    async fn a_file_rewritten_in_place_starts_from_what_it_held_before() {
        let project = Project::new().await;
        project.write("cells.h5ad", b"raw cells");
        call_session(&project, "filter", FILTER, &[("cells.h5ad", b"kept cells")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"png")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let first = derived(&project, &figure, json!({})).await;
        assert_eq!(first.derivation.level, Level::LastStep);
        assert_eq!(found(&first), [(GapCode::InputUnexplained, "cells.h5ad")]);
        let closed = derived(&project, &figure, from_outside(&["cells.h5ad"])).await;
        // Checked again, the file as it is now is not taken for the one before.
        let again = derived(&project, &figure, json!({})).await;
        for outcome in [closed, again] {
            assert_eq!(found(&outcome), []);
            assert_eq!(outcome.derivation.level, Level::Closed);
            let premises = &outcome.derivation.premises;
            assert_eq!(premises.len(), 1);
            assert_eq!(premises[0].sha256, Some(sha256(b"raw cells")));
            assert!(outcome.unused_origins.is_empty());
        }
    }

    #[tokio::test]
    async fn a_rewritten_file_is_followed_though_the_step_read_others_too() {
        let project = Project::new().await;
        project.write("raw.csv", b"raw");
        project.write("markers.csv", b"markers");
        let load = "ad.read_csv('raw.csv').write('cells.h5ad')";
        call_session(&project, "load", load, &[("cells.h5ad", b"one")]).await;
        call_session(&project, "annotate", ANNOTATE, &[("cells.h5ad", b"two")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"png")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;

        let open = derived(&project, &figure, from_outside(&["markers.csv"])).await;
        assert_eq!(open.derivation.level, Level::LastStep);
        assert_eq!(found(&open), [(GapCode::InputUnexplained, "raw.csv")]);

        let mut notes = from_outside(&["markers.csv", "raw.csv"]);
        notes["steps"] = json!([{ "file": "cells.h5ad", "does": "Names the cell types" }]);
        let closed = derived(&project, &figure, notes).await;
        assert_eq!(found(&closed), []);
        assert_eq!(closed.derivation.level, Level::Closed);
        assert_eq!(
            produced(&closed),
            [
                ("draw", "figures/a.png", Proof::Verified),
                ("annotate", "cells.h5ad", Proof::Verified),
                ("load", "cells.h5ad", Proof::Verified),
            ]
        );
        // What is said of the file is about the step that wrote it last.
        let does: Vec<&str> = closed
            .derivation
            .steps
            .iter()
            .map(|step| step.does.as_str())
            .collect();
        assert_eq!(does, ["", "Names the cell types", ""]);
    }

    #[tokio::test]
    async fn a_file_rewritten_twice_is_followed_through_both() {
        let project = Project::new().await;
        project.write("cells.h5ad", b"raw cells");
        project.write("markers.csv", b"markers");
        // All within a second, as far as the record tells.
        call_session(&project, "filter", FILTER, &[("cells.h5ad", b"one")]).await;
        call_session(&project, "annotate", ANNOTATE, &[("cells.h5ad", b"two")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"png")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let origins = from_outside(&["cells.h5ad", "markers.csv"]);
        let closed = derived(&project, &figure, origins).await;
        assert_eq!(found(&closed), []);
        assert_eq!(closed.derivation.level, Level::Closed);
        assert_eq!(
            produced(&closed),
            [
                ("draw", "figures/a.png", Proof::Verified),
                ("annotate", "cells.h5ad", Proof::Verified),
                ("filter", "cells.h5ad", Proof::Verified),
            ]
        );
        let cells = closed
            .derivation
            .premises
            .iter()
            .find(|premise| premise.path == "cells.h5ad")
            .unwrap();
        assert_eq!(cells.sha256, Some(sha256(b"raw cells")));
    }

    #[tokio::test]
    async fn a_file_changed_by_hand_before_it_was_rewritten_leaves_a_gap() {
        let project = Project::new().await;
        project.write("cells.h5ad", b"raw cells");
        project.write("markers.csv", b"markers");
        call_session(&project, "filter", FILTER, &[("cells.h5ad", b"one")]).await;
        project.write("cells.h5ad", b"edited by hand");
        call_session(&project, "annotate", ANNOTATE, &[("cells.h5ad", b"two")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"png")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let origins = from_outside(&["cells.h5ad", "markers.csv"]);
        let outcome = derived(&project, &figure, origins).await;
        assert_eq!(outcome.derivation.level, Level::LastStep);
        assert_eq!(found(&outcome), [(GapCode::ChangedAfterCode, "cells.h5ad")]);
        assert_eq!(
            produced(&outcome)[2],
            ("filter", "cells.h5ad", Proof::Recorded)
        );
    }

    #[tokio::test]
    async fn a_file_a_call_writes_and_reads_back_is_its_own() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        // Left there by an earlier call.
        project.write("tmp.csv", b"old");
        let code = "pd.read_csv('data/counts.csv').to_csv('tmp.csv')\n\
                    pd.read_csv('tmp.csv').plot().figure.savefig('figures/a.png')";
        let files: [(&str, &[u8]); 2] = [("tmp.csv", b"new"), ("figures/a.png", b"png")];
        call_session(&project, "draw", code, &files).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let closed = derived(&project, &figure, from_outside(&["data/counts.csv"])).await;
        assert_eq!(found(&closed), []);
        assert_eq!(closed.derivation.level, Level::Closed);
        assert_eq!(closed.derivation.steps[0].reads, ["data/counts.csv"]);
    }

    #[tokio::test]
    async fn a_rewritten_file_too_large_to_compare_leaves_the_chain_open() {
        let project = Project::new().await;
        // Takes no space on disk.
        std::fs::File::create(project.root.join("cells.h5ad"))
            .unwrap()
            .set_len(64 * 1024 * 1024 + 1)
            .unwrap();
        call_session(&project, "filter", FILTER, &[("cells.h5ad", b"kept cells")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"png")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let outcome = derived(&project, &figure, from_outside(&["cells.h5ad"])).await;
        assert_eq!(outcome.derivation.level, Level::LastStep);
        assert_eq!(found(&outcome), [(GapCode::ContentNotKept, "cells.h5ad")]);
        // The file now in the project is not what the step read.
        assert_eq!(outcome.derivation.premises[0].sha256, None);
    }

    #[tokio::test]
    async fn every_file_of_an_item_is_followed_to_its_own_version_of_the_data() {
        let project = Project::new().await;
        project.write("cells.h5ad", b"raw cells");
        project.write("markers.csv", b"markers");
        let filter = format!("{FILTER}\nplt.savefig('figures/b.png')");
        let files: [(&str, &[u8]); 2] = [("cells.h5ad", b"one"), ("figures/b.png", b"b")];
        call_session(&project, "filter", &filter, &files).await;
        call_session(&project, "annotate", ANNOTATE, &[("cells.h5ad", b"two")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"a")]).await;
        // The trace meets the oldest content of the data first.
        let figure = project
            .place(&["figures/b.png", "figures/a.png"], Place::default())
            .await;
        let open = derived(&project, &figure, from_outside(&["cells.h5ad"])).await;
        assert_eq!(found(&open), [(GapCode::InputUnexplained, "markers.csv")]);
        let origins = from_outside(&["cells.h5ad", "markers.csv"]);
        let closed = derived(&project, &figure, origins).await;
        assert_eq!(closed.derivation.level, Level::Closed);
        let mut steps = produced(&closed);
        steps.sort_by_key(|(id, path, _)| (*id, *path));
        assert_eq!(
            steps,
            [
                ("annotate", "cells.h5ad", Proof::Verified),
                ("draw", "figures/a.png", Proof::Verified),
                ("filter", "cells.h5ad", Proof::Verified),
                ("filter", "figures/b.png", Proof::Verified),
            ]
        );
        // The raw cells, which two ways lead to, are listed once.
        assert_eq!(closed.derivation.premises.len(), 2);
    }

    #[tokio::test]
    async fn an_earlier_version_of_a_table_does_not_vouch_for_the_one_in_the_paper() {
        let project = Project::new().await;
        execute(&project, "fit", "fit()", &[], &[("results/de.csv", b"one")]).await;
        let files: [(&str, &[u8]); 2] = [("results/de.csv", b"two"), ("figures/a.png", b"png")];
        execute(&project, "draw", "draw()", &["results/de.csv"], &files).await;
        read_before(&project, "draw", "results/de.csv", b"one").await;
        // The paper has a table that no code on record left.
        project.write("results/de.csv", b"edited by hand");
        let item = project
            .place(&["figures/a.png", "results/de.csv"], Place::default())
            .await;
        let outcome = derived(&project, &item, json!({})).await;
        assert!(produced(&outcome).contains(&("fit", "results/de.csv", Proof::Verified)));
        assert!(found(&outcome).contains(&(GapCode::StepMissing, "results/de.csv")));
        assert_eq!(outcome.derivation.level, Level::Stated);
    }

    #[tokio::test]
    async fn the_first_step_of_a_rewritten_file_can_be_declared_to_read_nothing() {
        let project = Project::new().await;
        let simulate = "simulate(seed=1).write('cells.h5ad')";
        call_session(&project, "simulate", simulate, &[("cells.h5ad", b"one")]).await;
        call_session(&project, "filter", FILTER, &[("cells.h5ad", b"two")]).await;
        call_session(&project, "draw", DRAW, &[("figures/a.png", b"png")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let open = derived(&project, &figure, json!({})).await;
        assert_eq!(found(&open), [(GapCode::InputsUnrecorded, "cells.h5ad")]);
        let simulated = json!({
            "steps": [{ "file": "cells.h5ad", "no_inputs": "Simulated with a seed" }],
        });
        // It stays said for the next check.
        for notes in [simulated, json!({})] {
            let closed = derived(&project, &figure, notes).await;
            assert_eq!(found(&closed), []);
            assert_eq!(closed.derivation.level, Level::Closed);
        }
    }

    #[tokio::test]
    async fn a_script_that_code_changed_in_place_is_not_one_that_it_ran() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        project.write("plot.py", b"draw(1)");
        let change = "p = Path('plot.py')\np.write_text(p.read_text().replace('1', '2'))";
        call_session(&project, "change", change, &[("plot.py", b"draw(2)")]).await;
        execute(
            &project,
            "draw",
            "draw(2)",
            &["data/counts.csv", "plot.py"],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let closed = derived(&project, &figure, from_outside(&["data/counts.csv"])).await;
        assert_eq!(closed.derivation.steps[1].reads, ["plot.py"]);
        assert_eq!(found(&closed), []);
        assert_eq!(closed.derivation.level, Level::Closed);
    }

    #[tokio::test]
    async fn a_step_without_inputs_closes_as_declared_for_that_execution_only() {
        let project = Project::new().await;
        execute(&project, "one", "draw()", &[], &[("figures/a.png", b"one")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let drawn = json!({
            "steps": [{ "file": "figures/a.png", "no_inputs": "Study design drawn by the code" }],
        });

        let closed = derived(&project, &figure, drawn.clone()).await;
        assert_eq!(closed.derivation.level, Level::Closed);
        let premise = &closed.derivation.premises[0];
        assert_eq!(
            (premise.path.as_str(), premise.kind, premise.what.as_str()),
            (
                "figures/a.png",
                PremiseKind::NoInput,
                "Study design drawn by the code"
            )
        );
        // It shows as said, not as something whose content was checked.
        let point = &closed.report()["starting_points"][0];
        assert_eq!(point["kind"], "no_input");
        assert!(point["content_kept"].is_null());
        // It stays said for the next check.
        let again = derived(&project, &figure, json!({})).await;
        assert_eq!(again.derivation.level, Level::Closed);
        assert_eq!(again.derivation.premises, closed.derivation.premises);

        // Other code made the figure since, and may have read something.
        execute(
            &project,
            "two",
            "df.plot()",
            &[],
            &[("figures/a.png", b"two")],
        )
        .await;
        project
            .place(
                &["figures/a.png"],
                Place {
                    item_id: Some(figure.clone()),
                    ..Place::default()
                },
            )
            .await;
        for _ in 0..2 {
            let open = derived(&project, &figure, json!({})).await;
            assert_eq!(open.derivation.level, Level::LastStep);
            assert_eq!(found(&open), [(GapCode::InputsUnrecorded, "figures/a.png")]);
            assert!(open.derivation.premises.is_empty());
        }
        let restated = derived(&project, &figure, drawn).await;
        assert_eq!(restated.derivation.level, Level::Closed);
    }

    #[tokio::test]
    async fn a_script_that_opens_no_data_closes_once_that_is_declared() {
        for (read, level) in [
            (&["scheme.py"][..], Level::Closed),
            // What is on record counts, whatever is declared.
            (&["scheme.py", "data/counts.csv"][..], Level::LastStep),
        ] {
            let project = Project::new().await;
            project.write("scheme.py", b"draw()\n");
            project.write("data/counts.csv", b"gene,n\n");
            execute(
                &project,
                "draw",
                "python scheme.py",
                read,
                &[("figures/a.png", b"png")],
            )
            .await;
            let figure = project.place(&["figures/a.png"], Place::default()).await;
            let drawn = json!({
                "steps": [{ "file": "figures/a.png", "no_inputs": "Drawn by the script" }],
            });
            let outcome = derived(&project, &figure, drawn).await;
            assert_eq!(outcome.derivation.level, level);
            let gaps: &[(GapCode, &str)] = if level == Level::Closed {
                &[]
            } else {
                &[(GapCode::InputUnexplained, "data/counts.csv")]
            };
            assert_eq!(found(&outcome), gaps);
            assert_eq!(
                outcome
                    .derivation
                    .premises
                    .iter()
                    .any(|premise| premise.kind == PremiseKind::NoInput),
                level == Level::Closed
            );
        }
    }

    #[tokio::test]
    async fn data_outside_the_project_closes_once_it_is_stated_and_declared() {
        let project = Project::new().await;
        let outside = "/wisp-no-such-folder/counts.csv";
        execute(
            &project,
            "draw",
            &format!("plot(read_csv('{outside}'))"),
            &[],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let unknown = derived(&project, &figure, json!({})).await;
        assert_eq!(
            found(&unknown),
            [(GapCode::InputsUnrecorded, "figures/a.png")]
        );

        let stated = json!({
            "steps": [{ "file": "figures/a.png", "reads": [outside] }],
            "origins": [{ "path": outside, "what": "Shared folder of the core" }],
        });
        let closed = derived(&project, &figure, stated).await;
        assert_eq!(found(&closed), []);
        assert_eq!(closed.derivation.level, Level::Closed);
        // Named, but without its content.
        assert_eq!(closed.derivation.premises[0].sha256, None);
    }

    #[tokio::test]
    async fn a_derivation_is_stale_once_the_figure_was_made_again() {
        let project = Project::new().await;
        execute(&project, "one", "plot()", &[], &[("figures/a.png", b"one")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let drawn = json!({
            "steps": [{ "file": "figures/a.png", "no_inputs": "Drawn by the code" }],
        });
        let outcome = derived(&project, &figure, drawn).await;
        assert_eq!(outcome.derivation.level, Level::Closed);

        execute(&project, "two", "plot()", &[], &[("figures/a.png", b"two")]).await;
        project
            .place(
                &["figures/a.png"],
                Place {
                    item_id: Some(figure.clone()),
                    ..Place::default()
                },
            )
            .await;
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        let listed = of_items(&[item(&project, &figure).await], &bindings);
        assert_eq!(listed.len(), 1);
        assert!(listed[0].stale);
        assert_eq!(listed[0].item_id, figure);

        // An item nobody derived has nothing to show.
        project.write("figures/b.png", b"b");
        let other = project.place(&["figures/b.png"], Place::default()).await;
        assert!(of_items(&[item(&project, &other).await], &bindings).is_empty());
    }

    #[tokio::test]
    async fn a_draft_checks_its_figures_again_from_what_was_stated_before() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"gene,n\nA,1\n");
        let plot = "plot('data/counts.csv')";
        let read = ["data/counts.csv"];
        execute(&project, "one", plot, &read, &[("figures/a.png", b"one")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let empty = crate::paper_results::add_item(&project.store, "draft", "b.png", None, None)
            .await
            .unwrap();
        let wanted = [figure.clone(), empty];
        let again = || recheck(&project.store, "p", &project.root, "draft", &wanted);

        // Nobody asked about the figure: the records alone grade it. The
        // item without a file is passed over.
        let first = again().await.unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].item_id, figure);
        assert!(!first[0].stale);
        assert_eq!(first[0].derivation.level, Level::LastStep);
        assert_eq!(first[0].derivation.gaps[0].code, GapCode::InputUnexplained);

        let question = "Is the cutoff of 10 reads the one in the methods?";
        let closed = derived(
            &project,
            &figure,
            json!({
                "steps": [{ "file": "figures/a.png", "does": "Plots the counts" }],
                "origins": [{ "path": "data/counts.csv", "what": "From the sequencing core" }],
                "open": [question],
            }),
        )
        .await;
        assert_eq!(closed.derivation.level, Level::Closed);

        // The figure is made again and the paper takes the new file.
        execute(&project, "two", plot, &read, &[("figures/a.png", b"two")]).await;
        project
            .place(
                &["figures/a.png"],
                Place {
                    item_id: Some(figure.clone()),
                    ..Place::default()
                },
            )
            .await;
        let bindings = project.store.list_evidence_bindings("draft").await.unwrap();
        assert!(of_items(&[item(&project, &figure).await], &bindings)[0].stale);

        // Checked again, it is about the new file, and what was stated stands.
        let second = again().await.unwrap();
        assert_eq!(second.len(), 1);
        assert!(!second[0].stale);
        let derivation = &second[0].derivation;
        assert_eq!(derivation.level, Level::Closed);
        let made = derivation
            .steps
            .iter()
            .find(|step| step.execution_id.as_deref() == Some("two"))
            .expect("the step that made the new file");
        assert_eq!(made.does, "Plots the counts");
        assert_eq!(derivation.premises[0].what, "From the sequencing core");
        assert!(derivation
            .gaps
            .iter()
            .any(|gap| gap.by == GapBy::Assistant && gap.subject == question));

        // A version that is being finalized is not written to.
        project
            .store
            .begin_publication_freeze(
                "draft",
                "attempt",
                &wisp_store::PublicationFreezePolicy::default(),
            )
            .await
            .unwrap();
        assert!(again().await.is_err());
    }

    #[tokio::test]
    async fn a_check_keeps_a_title_changed_while_it_ran() {
        let project = Project::new().await;
        execute(&project, "one", "plot()", &[], &[("figures/a.png", b"one")]).await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        // The item as it was read before the title changed.
        let before = item(&project, &figure).await;
        crate::paper_results::rename_item(&project.store, &figure, "draft", "Figure 1. Cells")
            .await
            .unwrap();

        derive(
            &project.store,
            "p",
            &project.root,
            &before,
            Notes::default(),
        )
        .await
        .unwrap();
        let kept = item(&project, &figure).await;
        assert_eq!(kept.title, "Figure 1. Cells");
        assert!(read(&kept).is_some());
    }

    #[tokio::test]
    async fn the_scripts_of_the_project_give_hints_for_gaps_and_never_a_level() {
        let project = Project::new().await;
        for (path, content) in [
            ("data/counts.csv", "gene,n\nA,1\n"),
            ("results/fit.csv", "gene,lfc\nA,2\n"),
            (
                "scripts/fit.py",
                "counts = pd.read_csv('data/counts.csv')\ncounts.to_csv('results/fit.csv')\n",
            ),
            (
                "scripts/plot.R",
                "fit <- read.csv('results/fit.csv')\nggsave('figures/a.png')\n",
            ),
        ] {
            project.write(path, content.as_bytes());
        }
        // A command ran the plotting script, and its record names only the
        // script: the table it opened is not on record.
        execute_in(
            &project,
            "plot",
            ("bash", None),
            "Rscript scripts/plot.R",
            &["scripts/plot.R"],
            &[("figures/a.png", b"png")],
        )
        .await;
        let figure = project.place(&["figures/a.png"], Place::default()).await;
        let first = derived(&project, &figure, json!({})).await;
        assert!(found(&first).contains(&(GapCode::ScriptInputsUnknown, "scripts/plot.R")));

        let listed = hints_of_items(&project.root, &[item(&project, &figure).await]).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0, figure);
        assert_eq!(
            listed[0].1,
            [GapHint {
                code: GapCode::ScriptInputsUnknown,
                subject: "scripts/plot.R".into(),
                kind: HintKind::ScriptReads,
                script: "scripts/plot.R".into(),
                line: 0,
                files: vec!["results/fit.csv".into()],
            }]
        );

        // The assistant states what the hint suggested. The table then turns
        // out to be made by nothing on record, and the scripts say which one
        // writes it: it is no starting data.
        let stated =
            json!({ "steps": [{ "file": "figures/a.png", "reads": ["results/fit.csv"] }] });
        let second = derived(&project, &figure, stated).await;
        assert!(found(&second).contains(&(GapCode::InputUnexplained, "results/fit.csv")));
        let scripts = project_scripts(&project.root).await;
        assert_eq!(
            hints(&scripts, &second.derivation),
            [GapHint {
                code: GapCode::InputUnexplained,
                subject: "results/fit.csv".into(),
                kind: HintKind::WrittenBy,
                script: "scripts/fit.py".into(),
                line: 2,
                files: vec!["data/counts.csv".into()],
            }]
        );
        // A hint changes nothing of the derivation.
        assert_eq!(second.derivation.level, Level::LastStep);
        assert_eq!(
            read(&item(&project, &figure).await).unwrap().gaps,
            second.derivation.gaps
        );

        // Two scripts that write the same file: none is named.
        project.write("scripts/other.py", b"table.to_csv('results/fit.csv')\n");
        let scripts = project_scripts(&project.root).await;
        assert!(hints(&scripts, &second.derivation).is_empty());

        // What the assistant only raised gets no hint, and a figure without
        // gaps of this kind does not have the scripts read.
        let asked = Derivation {
            gaps: vec![Gap {
                code: GapCode::InputUnexplained,
                subject: "results/fit.csv".into(),
                by: GapBy::Assistant,
                confirmed_at: None,
            }],
            ..second.derivation.clone()
        };
        assert!(hints(&project_scripts(&project.root).await, &asked).is_empty());
    }

    #[tokio::test]
    async fn an_item_without_a_file_has_nothing_to_derive() {
        let project = Project::new().await;
        let empty = crate::paper_results::add_item(&project.store, "draft", "a.png", None, None)
            .await
            .unwrap();
        let outcome = derived(&project, &empty, json!({})).await;
        assert_eq!(outcome.derivation.level, Level::None);
        assert_eq!(found(&outcome)[0].0, GapCode::NoFile);
    }
}
