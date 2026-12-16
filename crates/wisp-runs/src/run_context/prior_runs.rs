//! Whether another conversation of the project already did the work a Run is
//! about to do.
//!
//! A *repeat* is the same command in the same execution context, with nothing
//! it names known to have changed since. `run_in_context` holds it back and
//! says where the earlier results are. A *similar* Run shares data files and
//! tools, or is the same command after something changed. It only adds a note
//! to the submission, because the match is a guess.
//!
//! Conversations are compared, not turns: a Run of the same conversation is
//! already in the agent's context, so iterating there is never interrupted.

use super::{contains_obvious_secret, SubmitRunRequest};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use wisp_store::{RunRecord, RunStatus, StateScope, Store};

/// Earlier Runs compared, newest first. Code snapshots are kept for as many.
const RUNS_COMPARED: usize = wisp_store::RUN_CODE_SNAPSHOT_RUNS_KEPT as usize;
/// A shorter Run that registered no outputs costs less than the question.
const WORTH_MENTIONING_SECS: i64 = 60;
const RUNS_REPORTED: usize = 3;
const OUTPUTS_REPORTED: usize = 20;
const SCRIPT_SIZE_LIMIT: u64 = 256 * 1024;
const SCRIPT_COUNT_LIMIT: usize = 8;

const REPEAT_NEXT_ACTION: &str = "Nothing was submitted: another conversation of this project already ran this command. Tell the user which conversation, when, and where its outputs are, and ask whether to use them or run it again. Repeat this call with rerun=true only when the user wants a new Run or has already asked for one. If it is still running, monitor_run with its run_id waits for it. Files in not_checked could not be compared, so say so. When no user can answer (a scheduled or delegated task), use the earlier outputs if they cover the task, otherwise repeat with rerun=true.";
const SIMILAR_NOTE: &str = "The Run was submitted. Other conversations of this project ran something similar, judged only by shared files and tools, so it may be different work. Mention it to the user in one sentence with the conversation and outputs; if they prefer the earlier results, cancel this Run.";

const CODE_EXTENSIONS: &[&str] = &[
    "sh", "bash", "zsh", "ps1", "bat", "cmd", "py", "r", "rmd", "qmd", "ipynb", "pl", "jl", "nf",
    "smk", "wdl", "cwl", "sbatch", "pbs", "slurm", "lsf",
];
const SHELL_EXTENSIONS: &[&str] = &[
    "sh", "bash", "zsh", "ps1", "bat", "cmd", "sbatch", "pbs", "slurm", "lsf",
];
const DATA_EXTENSIONS: &[&str] = &[
    "fastq", "fq", "fasta", "fa", "fna", "faa", "gtf", "gff", "gff3", "bed", "bedgraph", "bw",
    "bigwig", "sam", "bam", "cram", "vcf", "bcf", "maf", "sra", "csv", "tsv", "txt", "xlsx", "xls",
    "parquet", "feather", "json", "jsonl", "h5", "hdf5", "h5ad", "h5mu", "loom", "mtx", "rds",
    "rda", "rdata", "qs", "npy", "npz", "pkl", "pt", "nc", "zarr", "tif", "tiff", "nii", "dcm",
    "mzml", "mzxml", "raw", "pdb", "cif", "sdf", "mol2", "smi", "nwk", "tree", "phy", "aln", "tar",
    "tgz",
];
const COMPRESSION_EXTENSIONS: &[&str] = &["gz", "bz2", "xz", "zst", "zip", "bgz"];

/// Words that start a command but say nothing about the work it does.
const GENERIC_PROGRAMS: &[&str] = &[
    "cd",
    "ls",
    "pwd",
    "echo",
    "printf",
    "mkdir",
    "cp",
    "mv",
    "rm",
    "ln",
    "cat",
    "head",
    "tail",
    "less",
    "grep",
    "sed",
    "awk",
    "sort",
    "uniq",
    "cut",
    "tr",
    "paste",
    "wc",
    "tee",
    "xargs",
    "find",
    "chmod",
    "touch",
    "date",
    "set",
    "export",
    "source",
    ".",
    "test",
    "[",
    "[[",
    "true",
    "false",
    "exit",
    "return",
    "for",
    "done",
    "fi",
    "case",
    "esac",
    "function",
    "local",
    "declare",
    "read",
    "trap",
    "wait",
    "sleep",
    "which",
    "type",
    "command",
    "eval",
    "unset",
    "shift",
    "ulimit",
    "module",
    "ml",
    "activate",
    "deactivate",
    "run",
    "exec",
    "python",
    "python3",
    "r",
    "rscript",
    "bash",
    "sh",
    "zsh",
    "perl",
    "julia",
    "pip",
    "pip3",
    "git",
    "du",
    "df",
    "gzip",
    "gunzip",
    "zcat",
    "pigz",
    "unpigz",
    "tar",
    "unzip",
    "{",
    "}",
];
/// Words in front of the program that does the work.
const PREFIX_WORDS: &[&str] = &[
    "time", "nohup", "exec", "sudo", "env", "then", "do", "else", "if", "elif", "while", "until",
    "!", "nice",
];
/// Launchers whose own arguments come before the program that does the work.
const LAUNCHERS: &[&str] = &[
    "conda",
    "mamba",
    "micromamba",
    "pixi",
    "singularity",
    "apptainer",
    "docker",
    "podman",
    "srun",
    "mpirun",
    "mpiexec",
    "uv",
];
/// Packages nearly every analysis loads.
const GENERIC_PACKAGES: &[&str] = &[
    "os",
    "sys",
    "re",
    "json",
    "pathlib",
    "argparse",
    "subprocess",
    "math",
    "time",
    "datetime",
    "collections",
    "itertools",
    "functools",
    "typing",
    "glob",
    "shutil",
    "csv",
    "warnings",
    "logging",
    "random",
    "io",
    "gzip",
    "pickle",
    "textwrap",
    "dataclasses",
    "__future__",
    "numpy",
    "pandas",
    "polars",
    "scipy",
    "matplotlib",
    "seaborn",
    "plotly",
    "sklearn",
    "torch",
    "anndata",
    "scanpy",
    "tqdm",
    "yaml",
    "seurat",
    "seuratobject",
    "singlecellexperiment",
    "matrix",
    "dplyr",
    "tidyr",
    "readr",
    "readxl",
    "tibble",
    "stringr",
    "purrr",
    "forcats",
    "ggplot2",
    "tidyverse",
    "magrittr",
    "cowplot",
    "patchwork",
    "rcolorbrewer",
    "scales",
    "optparse",
    "here",
    "stats",
    "utils",
    "base",
    "methods",
    "grid",
    "gridextra",
    "pheatmap",
    "jsonlite",
];

pub(super) enum Reminder {
    Repeat(serde_json::Value),
    Similar(serde_json::Value),
}

/// What an earlier Run left that the new one is compared with.
struct Earlier {
    run: RunRecord,
    conversation: Option<String>,
    scripts: Vec<(String, String, String)>,
    inputs: Vec<DeclaredInput>,
    outputs: Vec<serde_json::Value>,
}

struct DeclaredInput {
    path: String,
    size: Option<i64>,
    checksum: Option<String>,
}

/// A project script a command runs, as it was when the Run was submitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Script {
    pub path: String,
    pub text: String,
    pub checksum: String,
}

/// The project scripts `command` runs: those it names, unless it runs on
/// another machine, and those declared as inputs. One that is large, is not
/// text, or seems to hold a credential is left out.
pub(super) fn scripts_of(
    root: &Path,
    command: &str,
    input_refs: &[String],
    remote: bool,
) -> Vec<Script> {
    let mut paths: BTreeSet<String> = input_refs.iter().map(|path| normalize(path)).collect();
    if !remote {
        paths.extend(files_in(command));
    }
    let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    paths
        .iter()
        .filter(|path| is_code(path))
        .filter_map(|path| {
            let file = wisp_tools::safety::resolve_under_root(root, path).ok()?;
            let metadata = file.metadata().ok()?;
            if !metadata.is_file() || metadata.len() > SCRIPT_SIZE_LIMIT {
                return None;
            }
            let text = std::fs::read_to_string(&file).ok()?;
            if text.trim().is_empty() || contains_obvious_secret(&text) {
                return None;
            }
            let path = file
                .strip_prefix(&canonical_root)
                .map(|relative| normalize(&relative.to_string_lossy()))
                .unwrap_or_else(|_| path.clone());
            let checksum = hex::encode(Sha256::digest(text.as_bytes()));
            Some(Script {
                path,
                text,
                checksum,
            })
        })
        .take(SCRIPT_COUNT_LIMIT)
        .collect()
}

/// What to say about earlier Runs before `request` is submitted, if anything.
pub(super) async fn reminder(
    store: &Store,
    scope: &StateScope,
    root_frame_id: &str,
    request: &SubmitRunRequest,
    root: &Path,
) -> anyhow::Result<Option<Reminder>> {
    let remote = request.context_id.starts_with("ssh:");
    let input_refs: Vec<String> = request
        .input_paths
        .iter()
        .flatten()
        .map(|path| normalize(path))
        .collect();
    let scripts = {
        let (root, command, refs) = (
            root.to_path_buf(),
            request.command.clone(),
            input_refs.clone(),
        );
        tokio::task::spawn_blocking(move || scripts_of(&root, &command, &refs, remote)).await?
    };
    let work = Work::of(
        &request.command,
        scripts
            .iter()
            .map(|script| (script.path.as_str(), script.text.as_str())),
        &input_refs,
    );
    let candidates = store
        .list_runs_in_scope(scope)
        .await?
        .into_iter()
        .filter(|run| run.kind != "file_transfer" && (is_active(run) || succeeded(run)))
        .take(RUNS_COMPARED);

    let mut roots: HashMap<String, Option<String>> = HashMap::new();
    let mut files = CurrentFiles::new(root);
    let (mut repeats, mut similar) = (Vec::new(), Vec::new());
    for run in candidates {
        let owner = match run.frame_id.as_deref() {
            Some(frame) => {
                if !roots.contains_key(frame) {
                    roots.insert(frame.into(), store.root_frame_id(frame).await?);
                }
                roots[frame].clone()
            }
            None => None,
        };
        if owner.as_deref() == Some(root_frame_id) {
            continue;
        }
        let same_command = run.command.as_deref().map(squeeze) == Some(squeeze(&request.command));
        let earlier_scripts: Vec<_> = store
            .list_run_code_snapshots(&run.id)
            .await?
            .into_iter()
            .filter(|code| code.source_kind == "script")
            .filter_map(|code| Some((code.source_path?, code.checksum, code.source_text)))
            .collect();
        let earlier_refs: Vec<String> =
            serde_json::from_str(&run.input_refs_json).unwrap_or_default();
        let overlap = work.overlap(&Work::of(
            run.command.as_deref().unwrap_or_default(),
            earlier_scripts
                .iter()
                .map(|(path, _, text)| (path.as_str(), text.as_str())),
            &earlier_refs,
        ));
        if !same_command && overlap.is_none() {
            continue;
        }
        let Some(outputs) = outputs_of(store, &run.id, root).await? else {
            continue;
        };
        if !is_active(&run) && outputs.is_empty() && seconds(&run) < WORTH_MENTIONING_SECS {
            continue;
        }
        let earlier = Earlier {
            conversation: match owner.as_deref() {
                Some(frame) => store.session_title(frame).await?,
                None => None,
            },
            inputs: declared_inputs(store, &run.id).await?,
            scripts: earlier_scripts,
            outputs,
            run,
        };
        if same_command {
            let (changed, not_checked) = files
                .compare(&earlier, &request.command, &input_refs, &scripts, remote)
                .await;
            if changed.is_empty() && earlier.run.context_id == request.context_id {
                let mut value = describe(&earlier);
                value["not_checked"] = serde_json::json!(not_checked);
                repeats.push(value);
                if repeats.len() == RUNS_REPORTED {
                    break;
                }
            } else if similar.len() < RUNS_REPORTED {
                let mut value = describe(&earlier);
                value["same_command"] = true.into();
                value["changed_since"] = serde_json::json!(changed);
                similar.push(value);
            }
        } else if let Some((shared_files, shared_tools)) = overlap {
            if similar.len() == RUNS_REPORTED
                || files.all_replaced(&earlier.inputs, &shared_files).await
            {
                continue;
            }
            let mut value = describe(&earlier);
            value["shared_files"] = serde_json::json!(shared_files);
            value["shared_tools"] = serde_json::json!(shared_tools);
            similar.push(value);
        }
    }
    Ok(if !repeats.is_empty() {
        Some(Reminder::Repeat(serde_json::json!({
            "run_submitted": false,
            "already_run": repeats,
            "requires_confirmation": true,
            "next_action": REPEAT_NEXT_ACTION,
        })))
    } else if !similar.is_empty() {
        Some(Reminder::Similar(serde_json::json!({
            "similar_runs": similar,
            "similar_runs_note": SIMILAR_NOTE,
        })))
    } else {
        None
    })
}

fn succeeded(run: &RunRecord) -> bool {
    run.status == RunStatus::Succeeded
}

fn is_active(run: &RunRecord) -> bool {
    matches!(run.status, RunStatus::Submitted | RunStatus::Running)
}

fn seconds(run: &RunRecord) -> i64 {
    run.ended_at
        .zip(run.started_at)
        .map_or(0, |(ended, started)| ended - started)
}

fn describe(earlier: &Earlier) -> serde_json::Value {
    let run = &earlier.run;
    let at = |timestamp: i64| {
        chrono::DateTime::from_timestamp(timestamp, 0).map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
    };
    serde_json::json!({
        "run_id": run.id,
        "title": run.title,
        "conversation": earlier.conversation,
        "context_id": run.context_id,
        "status": run.status.as_str(),
        "started": at(run.started_at.unwrap_or(run.created_at)),
        "ended": run.ended_at.and_then(at),
        "duration_secs": seconds(run),
        "outputs": earlier.outputs,
    })
}

/// Where the outputs a Run registered are now. `None` when it registered some
/// and none is left, so there is nothing to reuse.
async fn outputs_of(
    store: &Store,
    run_id: &str,
    root: &Path,
) -> anyhow::Result<Option<Vec<serde_json::Value>>> {
    let registered = store.list_run_outputs(run_id).await?;
    if registered.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut outputs = Vec::new();
    for output in registered.into_iter().take(OUTPUTS_REPORTED) {
        let version = store
            .get_artifact_version(&output.artifact_version_id)
            .await?;
        let size = version.as_ref().and_then(|version| version.size_bytes);
        let stored = version.map(|version| version.storage_path);
        // The project file itself, unless something else was written there
        // since; then the copy kept when the Run ended.
        let in_place = (!output.source_path.contains("://"))
            .then(|| root.join(&output.source_path).metadata().ok())
            .flatten()
            .is_some_and(|file| size.is_none_or(|size| i64::try_from(file.len()) == Ok(size)));
        let kept = stored.filter(|path| path.contains("://") || root.join(path).exists());
        let path = if in_place {
            Some(output.source_path)
        } else {
            kept.or_else(|| Some(output.source_path).filter(|path| path.contains("://")))
        };
        if let Some(path) = path {
            let mut value = serde_json::json!({ "path": path });
            if path.contains("://") {
                value["existence_checked"] = false.into();
            }
            outputs.push(value);
        }
    }
    Ok((!outputs.is_empty()).then_some(outputs))
}

async fn declared_inputs(store: &Store, run_id: &str) -> anyhow::Result<Vec<DeclaredInput>> {
    let mut inputs = Vec::new();
    for input in store.list_run_inputs(run_id).await? {
        let Some(version_id) = input.artifact_version_id else {
            continue;
        };
        if let Some(version) = store.get_artifact_version(&version_id).await? {
            inputs.push(DeclaredInput {
                path: normalize(&input.source_ref),
                size: version.size_bytes,
                checksum: version.checksum,
            });
        }
    }
    Ok(inputs)
}

/// The project's files as they are now. A file is hashed at most once, and
/// only when its size matches what an earlier Run read.
struct CurrentFiles {
    root: PathBuf,
    checksums: HashMap<String, Option<String>>,
}

impl CurrentFiles {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            checksums: HashMap::new(),
        }
    }

    /// Whether `input` is still what the earlier Run read; `None` if unknown.
    async fn unchanged(&mut self, input: &DeclaredInput) -> Option<bool> {
        let file = wisp_tools::safety::resolve_under_root(&self.root, &input.path).ok()?;
        let size = i64::try_from(file.metadata().ok()?.len()).ok()?;
        let expected = input.checksum.as_deref()?;
        if input.size.is_some_and(|earlier| earlier != size) {
            return Some(false);
        }
        if !self.checksums.contains_key(&input.path) {
            let checksum = tokio::task::spawn_blocking(move || sha256_of(&file).ok())
                .await
                .ok()
                .flatten();
            self.checksums.insert(input.path.clone(), checksum);
        }
        let current = self.checksums[&input.path].as_deref()?;
        Some(current.eq_ignore_ascii_case(expected))
    }

    /// The files the command names that changed since `earlier` ran, and those
    /// that could not be compared. Undeclared files are judged by when they
    /// were last written: after the Run ended means changed.
    async fn compare(
        &mut self,
        earlier: &Earlier,
        command: &str,
        input_refs: &[String],
        scripts: &[Script],
        remote: bool,
    ) -> (Vec<String>, Vec<String>) {
        let (mut changed, mut not_checked) = (Vec::new(), Vec::new());
        let named = files_in(command);
        let declared: BTreeSet<String> = input_refs.iter().cloned().collect();
        for path in named.union(&declared) {
            if let Some(input) = earlier
                .inputs
                .iter()
                .find(|input| same_file(&input.path, path))
            {
                match self.unchanged(input).await {
                    Some(true) => {}
                    Some(false) => changed.push(path.clone()),
                    None => not_checked.push(path.clone()),
                }
                continue;
            }
            if let (Some(script), Some((_, checksum, _))) = (
                scripts.iter().find(|script| same_file(&script.path, path)),
                earlier
                    .scripts
                    .iter()
                    .find(|(earlier_path, _, _)| same_file(earlier_path, path)),
            ) {
                if &script.checksum != checksum {
                    changed.push(path.clone());
                }
                continue;
            }
            if remote && !declared.contains(path) {
                not_checked.push(path.clone());
                continue;
            }
            match modified_at(&self.root.join(path)) {
                Some(modified) => {
                    if earlier.run.ended_at.is_some_and(|ended| modified > ended) {
                        changed.push(path.clone());
                    }
                }
                None => not_checked.push(path.clone()),
            }
        }
        // Data a script names itself, which the command line does not show.
        for script in scripts {
            for path in files_in(&script.text) {
                if remote || is_code(&path) || named.contains(&path) || declared.contains(&path) {
                    continue;
                }
                let written = modified_at(&self.root.join(&path));
                if written
                    .zip(earlier.run.ended_at)
                    .is_some_and(|(m, e)| m > e)
                    && !changed.contains(&path)
                {
                    changed.push(path);
                }
            }
        }
        (changed, not_checked)
    }

    /// Whether every shared file is known to hold other content now, as when
    /// a pipeline is fed new data under the same name.
    async fn all_replaced(&mut self, inputs: &[DeclaredInput], shared: &[String]) -> bool {
        for path in shared {
            let Some(input) = inputs.iter().find(|input| same_file(&input.path, path)) else {
                return false;
            };
            if self.unchanged(input).await != Some(false) {
                return false;
            }
        }
        true
    }
}

fn modified_at(path: &Path) -> Option<i64> {
    let modified = path.metadata().ok()?.modified().ok()?;
    let since_epoch = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since_epoch.as_secs()).ok()
}

fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex::encode(digest.finalize()));
        }
        digest.update(&buffer[..read]);
    }
}

/// The data files and the distinctive tools of a Run.
#[derive(Debug, Default, PartialEq, Eq)]
struct Work {
    data: BTreeSet<String>,
    tools: BTreeSet<String>,
}

impl Work {
    /// `scripts` are paths with their text.
    fn of<'a>(
        command: &'a str,
        scripts: impl Iterator<Item = (&'a str, &'a str)>,
        input_refs: &[String],
    ) -> Self {
        let mut work = Self {
            data: input_refs.iter().map(|path| normalize(path)).collect(),
            tools: BTreeSet::new(),
        };
        for (path, text) in std::iter::once(("command.sh", command)).chain(scripts) {
            work.data.extend(files_in(text));
            if extension(path).is_some_and(|kind| SHELL_EXTENSIONS.contains(&kind.as_str())) {
                work.tools.extend(programs_in(text));
            }
            work.tools.extend(packages_in(text));
        }
        work.data.retain(|path| !is_code(path));
        work
    }

    /// The shared data and tools, when at least half of the data of either
    /// side is shared. One reference genome used by every sample is not
    /// enough, nor is one table that different analyses read.
    fn overlap(&self, other: &Self) -> Option<(Vec<String>, Vec<String>)> {
        let tools: Vec<String> = self.tools.intersection(&other.tools).cloned().collect();
        let data: Vec<String> = self
            .data
            .iter()
            .filter(|path| other.data.iter().any(|earlier| same_file(path, earlier)))
            .cloned()
            .collect();
        let smaller = self.data.len().min(other.data.len());
        (!tools.is_empty() && !data.is_empty() && data.len() * 2 >= smaller)
            .then_some((data, tools))
    }
}

/// `./a\b` and `a/b` are one path.
fn normalize(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let path = path.strip_prefix("path:").unwrap_or(&path);
    path.trim_start_matches("./").to_string()
}

/// Whether two spellings can name one file: equal, or one is the tail of the
/// other, as for an absolute path or an input staged flat on a server.
fn same_file(a: &str, b: &str) -> bool {
    let tail = |long: &str, short: &str| {
        long.strip_suffix(short)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    };
    tail(a, b) || tail(b, a)
}

fn squeeze(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extension(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?.to_ascii_lowercase();
    let (stem, last) = name.rsplit_once('.')?;
    let (stem, last) = if COMPRESSION_EXTENSIONS.contains(&last) {
        stem.rsplit_once('.')?
    } else {
        (stem, last)
    };
    (!stem.is_empty()).then(|| last.to_string())
}

fn is_code(path: &str) -> bool {
    extension(path).is_some_and(|extension| CODE_EXTENSIONS.contains(&extension.as_str()))
}

/// The scripts and data files `text` names, by extension. A name built from a
/// variable is skipped: `${sample}.bam` is another file in every script.
fn files_in(text: &str) -> BTreeSet<String> {
    text.split(|c: char| c.is_whitespace() || "\"'`=,;()|&<>[]".contains(c))
        .filter(|word| !word.contains(['$', '{', '}', '%', '*', '?']))
        .map(normalize)
        .filter(|word| {
            extension(word).is_some_and(|extension| {
                CODE_EXTENSIONS.contains(&extension.as_str())
                    || DATA_EXTENSIONS.contains(&extension.as_str())
            })
        })
        .collect()
}

/// The programs shell text starts, without those that say nothing about the
/// work. The body of a here-document is another language, so it is skipped.
fn programs_in(text: &str) -> BTreeSet<String> {
    let text = text.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut programs = BTreeSet::new();
    let mut here_document: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(end) = &here_document {
            if line == end {
                here_document = None;
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        here_document = line
            .split_once("<<")
            .filter(|(_, rest)| !rest.starts_with('<'))
            .and_then(|(_, rest)| {
                rest.trim_start_matches(['-', ' '])
                    .split_whitespace()
                    .next()
            })
            .map(|word| word.trim_matches(['"', '\'']).to_string());
        for segment in line.split([';', '|', '&', '(', ')', '`']) {
            let mut words = segment
                .split_whitespace()
                .skip_while(|word| PREFIX_WORDS.contains(word) || word.contains('='));
            let Some(first) = words.next() else {
                continue;
            };
            let first = program_name(first);
            if LAUNCHERS.contains(&first.as_str()) {
                let mut after_flag = false;
                for word in words {
                    if !after_flag && !word.starts_with('-') {
                        programs.insert(program_name(word));
                    }
                    after_flag = word.starts_with('-') && !word.contains('=');
                }
            } else if first.starts_with("python") {
                let mut words = words.skip_while(|word| *word != "-m");
                if let (Some(_), Some(module)) = (words.next(), words.next()) {
                    programs.insert(module.to_ascii_lowercase());
                }
            } else {
                programs.insert(first);
            }
        }
    }
    programs.retain(|program| {
        program.starts_with(|c: char| c.is_ascii_alphabetic())
            && program
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
            && extension(program).is_none()
            && !GENERIC_PROGRAMS.contains(&program.as_str())
            && !GENERIC_PACKAGES.contains(&program.as_str())
    });
    programs
}

fn program_name(word: &str) -> String {
    let name = normalize(word.trim_matches(['"', '\'']));
    let name = name.rsplit('/').next().unwrap_or_default();
    name.trim_end_matches(".exe").to_ascii_lowercase()
}

/// The Python and R packages `text` loads, without the ubiquitous ones.
fn packages_in(text: &str) -> BTreeSet<String> {
    let mut packages = BTreeSet::new();
    let leading_name = |text: &str| -> String {
        text.trim_start_matches([' ', '"', '\''])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "._".contains(*c))
            .collect()
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(modules) = line.strip_prefix("import ") {
            packages.extend(modules.split(',').map(leading_name));
        } else if let Some(module) = line
            .strip_prefix("from ")
            .filter(|rest| rest.contains(" import "))
        {
            packages.insert(leading_name(module));
        }
        for call in ["library(", "require(", "requireNamespace("] {
            packages.extend(line.split(call).skip(1).map(leading_name));
        }
    }
    packages
        .into_iter()
        .filter_map(|package| {
            // `import a.b` is package a; R names may hold a dot of their own.
            let package = package.to_ascii_lowercase();
            let top = package.split('.').next().unwrap_or_default();
            (!top.is_empty()
                && !GENERIC_PACKAGES.contains(&top)
                && !GENERIC_PACKAGES.contains(&package.as_str()))
            .then(|| top.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(command: &str, scripts: &[(&str, &str)], inputs: &[&str]) -> Work {
        let inputs: Vec<String> = inputs.iter().map(|path| path.to_string()).collect();
        Work::of(command, scripts.iter().copied(), &inputs)
    }

    #[test]
    fn a_rewritten_alignment_script_is_similar() {
        let earlier = work(
            "bash align.sh",
            &[(
                "align.sh",
                "STAR --genomeDir idx \\\n  --readFilesIn data/a_1.fq.gz data/a_2.fq.gz\n",
            )],
            &[],
        );
        let later = work(
            "conda run -n rna STAR --readFilesIn ./data/a_1.fq.gz ./data/a_2.fq.gz",
            &[],
            &[],
        );
        let (files, tools) = later.overlap(&earlier).unwrap();
        assert_eq!(files, ["data/a_1.fq.gz", "data/a_2.fq.gz"]);
        assert_eq!(tools, ["star"]);
    }

    #[test]
    fn one_shared_reference_or_one_shared_table_is_not_similar() {
        let sample = |name: &str| {
            let command = format!(
                "hisat2 -x ref/genome.fa -1 {name}_1.fq.gz -2 {name}_2.fq.gz -S {name}.sam"
            );
            work(&command, &[], &[])
        };
        assert!(sample("s1").overlap(&sample("s2")).is_none());

        let plot = work(
            "Rscript plot.R",
            &[("plot.R", "library(ggplot2)\nresults <- 1")],
            &["counts.csv"],
        );
        let test = work(
            "Rscript de.R",
            &[("de.R", "library(DESeq2)\nresults <- 1")],
            &["counts.csv"],
        );
        assert!(plot.overlap(&test).is_none());
        let again = work(
            "Rscript de2.R",
            &[("de2.R", "library(DESeq2)")],
            &["counts.csv"],
        );
        assert_eq!(again.overlap(&test).unwrap().1, ["deseq2"]);
    }

    #[test]
    fn programs_skip_wrappers_assignments_and_shell_plumbing() {
        let programs = programs_in(
            "# bwa in a comment\nOMP_NUM_THREADS=4 time /opt/bin/salmon quant | tee log.txt\n\
             cd out && python -m macs3 callpeak; python3 run.py\n\
             python - <<'EOF'\nresults = load()\nEOF\nfastqc a.fq",
        );
        assert_eq!(
            programs.into_iter().collect::<Vec<_>>(),
            ["fastqc", "macs3", "salmon"]
        );
    }

    #[test]
    fn names_built_from_variables_are_not_files() {
        let files = files_in("samtools sort ${s}.bam -o out/*.bam ref.fa np.mean x=data\\t.csv");
        assert_eq!(
            files.into_iter().collect::<Vec<_>>(),
            ["data/t.csv", "ref.fa"]
        );
    }

    #[test]
    fn one_file_may_be_spelled_several_ways() {
        assert!(same_file("data/a.csv", "data/a.csv"));
        assert!(same_file("/home/u/p/data/a.csv", "data/a.csv"));
        assert!(same_file("a.csv", "data/a.csv"));
        assert!(!same_file("data/ba.csv", "a.csv"));
    }
}
