//! The folder a paper is submitted from: every figure and table under the
//! name it has in the paper, with its source data, its code and a list of
//! where each came from.
//!
//! The figures are the paper's own kept copies, checked against the checksum
//! they were put into the paper with. Data and code that were only read are
//! taken as they are in the project now, and the list says so.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use wisp_store::publication_lineage::recorded_execution;
use wisp_store::{
    same_workspace_path, workspace_path_of, ArtifactMaterialization, ArtifactVersionContext,
    EvidenceSelectionState, EvidenceSourceKind, PublicationItem, PublicationItemKind, Store,
};

use crate::execution_outputs::hash_file;
use crate::paper_results::{changed_inputs, numbered, recorded_inputs, result_kind, ResultKind};
use crate::publication_capsule::SecurityScan;

/// A larger input is named in the list instead of copied: raw data belongs in
/// a repository, not in a submission.
const INPUT_LIMIT: u64 = 50 * 1024 * 1024;
const CODE_LIMIT: u64 = 2 * 1024 * 1024;

/// What the person should look at before submitting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportIssueKind {
    /// The figure or table has no file.
    Empty,
    /// Neither the paper's copy nor the project's file has the content the
    /// paper uses.
    Unavailable,
    /// Nothing recorded says how the file was made.
    SourceUnknown,
    /// The code seems to hold a password or key.
    PossibleSecret,
    /// An input is not what the figure or table was made from any more.
    InputChanged,
    /// An input is too large to copy or no longer there.
    InputLeftOut,
}

impl ExportIssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Unavailable => "unavailable",
            Self::SourceUnknown => "source_unknown",
            Self::PossibleSecret => "possible_secret",
            Self::InputChanged => "input_changed",
            Self::InputLeftOut => "input_left_out",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportIssue {
    pub kind: ExportIssueKind,
    /// The figure or table, as the paper calls it.
    pub item: String,
    /// The file it is about, when there is one.
    pub file: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaperExport {
    pub folder: PathBuf,
    /// Figures and tables that have at least one file in the folder.
    pub items: usize,
    pub files: usize,
    pub issues: Vec<ExportIssue>,
}

/// The language of the list and the note; file names stay in English, which
/// is what journals ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportLanguage {
    English,
    Chinese,
}

/// `text` as one name no file system refuses.
fn file_name(text: &str, limit: usize) -> String {
    let mut name = String::new();
    for character in text.chars().take(limit) {
        let replaced = if character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            ) {
            ' '
        } else {
            character
        };
        if replaced != ' ' || !name.ends_with(' ') {
            name.push(replaced);
        }
    }
    // Windows drops a trailing dot or space.
    let name = name.trim().trim_end_matches(['.', ' ']).to_owned();
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.ends_with(|last: char| last.is_ascii_digit()));
    if name.is_empty() {
        "untitled".into()
    } else if device {
        format!("_{name}")
    } else {
        name
    }
}

/// “Figure 1” for “Figure 1. Survival by group”; any other title whole.
fn item_label(title: &str) -> String {
    match numbered(title) {
        Some((label, number, _)) => file_name(&format!("{label}{number}"), 60),
        None => file_name(title, 60),
    }
}

/// Hands out paths inside the export, never one twice. Compared without
/// case, as Windows and macOS do.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    fn take(&mut self, folder: &str, stem: &str, extension: &str) -> String {
        let suffix = if extension.is_empty() {
            String::new()
        } else {
            format!(".{extension}")
        };
        let mut path = format!("{folder}/{stem}{suffix}");
        let mut next = 2;
        while !self.0.insert(path.to_lowercase()) {
            path = format!("{folder}/{stem} ({next}){suffix}");
            next += 1;
        }
        path
    }
}

/// The paper's figures, tables and supplements in the order the outline
/// shows them.
fn outline(items: &[PublicationItem]) -> Vec<&PublicationItem> {
    fn visit<'a>(
        parent: Option<&str>,
        items: &'a [PublicationItem],
        seen: &mut HashSet<&'a str>,
        out: &mut Vec<&'a PublicationItem>,
    ) {
        let mut children: Vec<&PublicationItem> = items
            .iter()
            .filter(|item| item.parent_item_id.as_deref() == parent)
            .collect();
        children.sort_by_key(|item| item.ordinal);
        for item in children {
            if seen.insert(&item.id) {
                out.push(item);
                visit(Some(&item.id), items, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    visit(None, items, &mut HashSet::new(), &mut out);
    out.retain(|item| {
        matches!(
            item.kind,
            PublicationItemKind::Figure
                | PublicationItemKind::Table
                | PublicationItemKind::Supplement
        )
    });
    out
}

fn split_name(path: &str) -> (String, String) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => {
            (stem.to_owned(), extension.to_ascii_lowercase())
        }
        _ => (name.to_owned(), String::new()),
    }
}

/// Whether a file is code by its type.
pub(crate) fn is_code(path: &str) -> bool {
    matches!(
        split_name(path).1.as_str(),
        "py" | "r" | "rmd" | "qmd" | "ipynb" | "sh" | "jl" | "m" | "pl" | "sql" | "smk" | "nf"
    )
}

fn code_extension(language: &str) -> &'static str {
    match language.to_ascii_lowercase().as_str() {
        "python" | "py" => "py",
        "r" => "R",
        "shell" | "bash" | "sh" | "zsh" => "sh",
        "julia" => "jl",
        "sql" => "sql",
        _ => "txt",
    }
}

/// Where the bytes a paper uses can be read: its own copy first, then the
/// project's file while that still has the same content.
fn exact_file(root: &Path, result: &ArtifactVersionContext) -> Option<PathBuf> {
    let version = &result.version;
    let matches = |path: &Path| {
        hash_file(path, u64::MAX)
            .ok()
            .flatten()
            .is_some_and(|(sha256, _)| Some(sha256.as_str()) == version.checksum.as_deref())
    };
    let kept = (version.materialization == ArtifactMaterialization::Snapshot)
        .then(|| wisp_tools::safety::resolve_under_root(root, &version.storage_path).ok())
        .flatten();
    let live = result
        .logical_key
        .as_deref()
        .and_then(workspace_path_of)
        .and_then(|path| wisp_tools::safety::resolve_under_root(root, path).ok());
    kept.into_iter().chain(live).find(|path| matches(path))
}

/// A project file that was read, as it is now, unless it is missing or over
/// `limit`.
fn live_file(root: &Path, path: &str, limit: u64) -> Option<PathBuf> {
    let file = wisp_tools::safety::resolve_under_root(root, path).ok()?;
    let metadata = std::fs::metadata(&file).ok()?;
    (metadata.is_file() && metadata.len() <= limit).then_some(file)
}

/// How one file came to be.
#[derive(Clone, Default)]
struct Source {
    /// The conversation or run, as it is called.
    made_by: String,
    in_conversation: bool,
    made_at: i64,
    /// The file is known to be what this code wrote, by checksum or by the
    /// run that kept it.
    exact: bool,
    /// The code itself: what to call it, its type, and the text.
    code: Vec<(String, String, String)>,
    inputs: Vec<String>,
}

async fn source_of(store: &Store, result: &ArtifactVersionContext) -> Result<Option<Source>> {
    if let Some(run_id) = result.version.producing_run_id.as_deref() {
        let Some(run) = store.get_run(run_id).await? else {
            return Ok(None);
        };
        let code = store
            .list_run_code_snapshots(run_id)
            .await?
            .into_iter()
            .filter(|snapshot| !snapshot.source_text.trim().is_empty())
            .map(|snapshot| {
                let (stem, extension) =
                    split_name(snapshot.source_path.as_deref().unwrap_or("command.sh"));
                (stem, extension, snapshot.source_text)
            })
            .collect();
        let inputs = store
            .list_run_inputs(run_id)
            .await?
            .into_iter()
            .map(|input| {
                workspace_path_of(&input.source_ref)
                    .unwrap_or(&input.source_ref)
                    .to_owned()
            })
            .collect();
        return Ok(Some(Source {
            made_by: run.title,
            in_conversation: false,
            made_at: run.ended_at.unwrap_or(run.created_at),
            exact: true,
            code,
            inputs,
        }));
    }
    let Some(execution) = recorded_execution(store, result).await? else {
        return Ok(None);
    };
    let log = execution.log;
    Ok(Some(Source {
        made_by: execution.conversation.unwrap_or_default(),
        in_conversation: true,
        made_at: execution.created_at,
        exact: execution.content_matched,
        code: if log.source.trim().is_empty() {
            Vec::new()
        } else {
            vec![(
                format!("{} {}", log.language, log.cell_index),
                code_extension(&log.language).to_owned(),
                log.source,
            )]
        },
        // One that the code wrote again no longer holds what it read.
        inputs: log
            .files_read
            .into_iter()
            .filter(|read| {
                !log.files_written
                    .iter()
                    .any(|written| same_workspace_path(written, read))
            })
            .collect(),
    }))
}

struct Copy {
    from: PathBuf,
    /// Inside the export.
    to: String,
    /// Refuse the copy when it does not come out with this checksum.
    sha256: Option<String>,
}

struct Row {
    item: String,
    exported: String,
    project_path: String,
    sha256: String,
    source: Option<Source>,
    code_files: Vec<String>,
    input_files: Vec<String>,
}

fn csv_line(cells: &[String]) -> String {
    let mut line = cells
        .iter()
        .map(|cell| {
            // A spreadsheet runs a cell that starts like a formula.
            let cell = if cell.starts_with(['=', '+', '-', '@']) {
                format!("'{cell}")
            } else {
                cell.clone()
            };
            if cell.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", cell.replace('"', "\"\""))
            } else {
                cell
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    line.push_str("\r\n");
    line
}

fn source_list(rows: &[Row], language: ExportLanguage) -> String {
    let zh = language == ExportLanguage::Chinese;
    let header: [&str; 10] = if zh {
        [
            "图表",
            "导出的文件",
            "项目里的文件",
            "SHA-256",
            "由什么生成",
            "对话或运行",
            "生成时间",
            "来源可信度",
            "代码",
            "输入文件",
        ]
    } else {
        [
            "Item",
            "Exported file",
            "Project file",
            "SHA-256",
            "Made by",
            "Conversation or run",
            "Made at",
            "Source certainty",
            "Code",
            "Input files",
        ]
    };
    // Excel only reads UTF-8 that says so.
    let mut text = String::from("\u{feff}");
    text.push_str(&csv_line(&header.map(str::to_owned)));
    for row in rows {
        let (kind, title, at, certainty) = match &row.source {
            Some(source) => (
                match (source.in_conversation, zh) {
                    (true, true) => "对话里的代码",
                    (true, false) => "Code in a conversation",
                    (false, true) => "运行",
                    (false, false) => "Run",
                },
                source.made_by.clone(),
                chrono::DateTime::from_timestamp(source.made_at, 0)
                    .map(|at| {
                        at.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_default(),
                match (source.exact, zh) {
                    (true, true) => "精确（文件内容对得上）",
                    (true, false) => "Exact (content matches)",
                    (false, true) => "较可信（按文件路径和时间推断）",
                    (false, false) => "Likely (by file path and time)",
                },
            ),
            None => (
                if zh { "没有记录" } else { "Not recorded" },
                String::new(),
                String::new(),
                "",
            ),
        };
        text.push_str(&csv_line(&[
            row.item.clone(),
            row.exported.clone(),
            row.project_path.clone(),
            row.sha256.clone(),
            kind.to_owned(),
            title,
            at,
            certainty.to_owned(),
            row.code_files.join("; "),
            row.input_files.join("; "),
        ]));
    }
    text
}

fn read_me(paper: &str, version: &str, list: &str, language: ExportLanguage) -> String {
    let at = chrono::Local::now().format("%Y-%m-%d %H:%M");
    match language {
        ExportLanguage::Chinese => format!(
            "{paper}\r\n{version}\r\n{at} 由 Wisp Science 导出\r\n\r\n\
             Figures        正文图\r\n\
             Tables         正文表\r\n\
             Supplementary  补充图表\r\n\
             Source data    图表的源数据，以及生成图表的代码读过的数据文件\r\n\
             Code           生成图表的代码\r\n\
             {list}   每个文件对应的代码、输入和校验值\r\n\r\n\
             Figures、Tables 和 Supplementary 里的文件与放进论文时的内容完全一致。\r\n\
             代码读过的数据和脚本文件是导出这一刻项目里的版本，不一定与当时相同。\r\n"
        ),
        ExportLanguage::English => format!(
            "{paper}\r\n{version}\r\nExported by Wisp Science, {at}\r\n\r\n\
             Figures        Main figures\r\n\
             Tables         Main tables\r\n\
             Supplementary  Supplementary figures and tables\r\n\
             Source data    Source data, and the data files the code read\r\n\
             Code           The code that made each figure and table\r\n\
             {list}   The code, inputs and checksum of every file\r\n\r\n\
             Files in Figures, Tables and Supplementary are exactly what was put into the paper.\r\n\
             Data and script files the code read are copied as they are in the project now,\r\n\
             which may differ from when the code ran.\r\n"
        ),
    }
}

/// A folder inside `parent` that did not exist before.
fn new_folder(parent: &Path, name: &str) -> std::io::Result<PathBuf> {
    let mut next = 1;
    loop {
        let folder = parent.join(if next == 1 {
            name.to_owned()
        } else {
            format!("{name} ({next})")
        });
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && next < 1000 => {
                next += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Writes the paper's figures and tables into a new folder inside `parent`.
/// Works on a draft as well as on a finalized version, and changes neither
/// the paper nor the project.
pub async fn export_paper(
    store: &Store,
    root: &Path,
    revision_id: &str,
    parent: &Path,
    language: ExportLanguage,
    scan: SecurityScan,
) -> Result<PaperExport> {
    ensure!(parent.is_dir(), "The chosen folder is not available");
    let revision = store
        .get_publication_revision(revision_id)
        .await?
        .context("That version of the paper no longer exists")?;
    let paper = store
        .get_publication(&revision.publication_id)
        .await?
        .context("That paper no longer exists")?;
    let items = store.list_publication_items(revision_id).await?;
    let bindings = store.list_evidence_bindings(revision_id).await?;

    let mut names = Names::default();
    let mut copies: Vec<Copy> = Vec::new();
    let mut texts: Vec<(String, String)> = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut issues: Vec<ExportIssue> = Vec::new();
    let mut labels: HashMap<String, usize> = HashMap::new();
    let mut exported_items = HashSet::new();

    for item in outline(&items) {
        let mut label = item_label(&item.title);
        let used = labels.entry(label.to_lowercase()).or_default();
        *used += 1;
        if *used > 1 {
            label = format!("{label} ({used})");
        }
        let issue = |kind, file: Option<String>| ExportIssue {
            kind,
            item: item.title.clone(),
            file,
        };
        let mut results = Vec::new();
        for binding in bindings.iter().filter(|binding| {
            binding.item_id.as_deref() == Some(&item.id)
                && binding.selection_state == EvidenceSelectionState::Selected
                && binding.source_kind == EvidenceSourceKind::ArtifactVersion
        }) {
            let Some(version) = binding.artifact_version_id.as_deref() else {
                continue;
            };
            if let Some(result) = store.get_artifact_version_context(version).await? {
                results.push(result);
            }
        }
        if results.is_empty() {
            issues.push(issue(ExportIssueKind::Empty, None));
            continue;
        }
        // A table bound to a figure is the data behind it.
        let is_main = |result: &ArtifactVersionContext| match item.kind {
            PublicationItemKind::Figure => {
                result_kind(&result.filename) == Some(ResultKind::Figure)
            }
            PublicationItemKind::Table => result_kind(&result.filename).is_some(),
            _ => true,
        };
        let folder = match item.kind {
            PublicationItemKind::Figure => "Figures",
            PublicationItemKind::Table => "Tables",
            _ => "Supplementary",
        };
        let mut formats: HashMap<String, usize> = HashMap::new();
        for result in results.iter().filter(|result| is_main(result)) {
            *formats.entry(split_name(&result.filename).1).or_default() += 1;
        }
        // Two files of one figure often come from the same code.
        let mut code_written: HashMap<String, String> = HashMap::new();
        let mut inputs_written: HashMap<String, String> = HashMap::new();
        let mut inputs_changed: HashSet<String> = HashSet::new();
        for result in &results {
            let (stem, extension) = split_name(&result.filename);
            let stem = file_name(&stem, 80);
            let Some(file) = ({
                let (root, result) = (root.to_path_buf(), result.clone());
                tokio::task::spawn_blocking(move || exact_file(&root, &result)).await?
            }) else {
                issues.push(issue(
                    ExportIssueKind::Unavailable,
                    Some(result.filename.clone()),
                ));
                continue;
            };
            let exported = if is_main(result) {
                let name = if formats.get(&extension).copied().unwrap_or_default() > 1 {
                    format!("{label} - {stem}")
                } else {
                    label.clone()
                };
                exported_items.insert(item.id.clone());
                names.take(folder, &name, &extension)
            } else {
                names.take("Source data", &format!("{label} - {stem}"), &extension)
            };
            copies.push(Copy {
                from: file,
                to: exported.clone(),
                sha256: result.version.checksum.clone(),
            });

            let inputs = recorded_inputs(store, result).await?;
            let changed = {
                let root = root.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    changed_inputs(&root, &inputs, &mut HashMap::new())
                })
                .await?
            };
            for input in changed {
                if inputs_changed.insert(input.clone()) {
                    issues.push(issue(ExportIssueKind::InputChanged, Some(input)));
                }
            }

            let source = source_of(store, result).await?;
            let mut code_files = Vec::new();
            let mut input_files = Vec::new();
            match &source {
                Some(source) => {
                    for (name, code_type, text) in &source.code {
                        if let Some(written) = code_written.get(text) {
                            code_files.push(written.clone());
                            continue;
                        }
                        if !scan(text, false).is_empty() {
                            issues.push(issue(ExportIssueKind::PossibleSecret, Some(name.clone())));
                        }
                        let to = names.take(
                            "Code",
                            &format!("{label} - {}", file_name(name, 80)),
                            code_type,
                        );
                        texts.push((to.clone(), text.clone()));
                        code_written.insert(text.clone(), to.clone());
                        code_files.push(to);
                    }
                    for input in &source.inputs {
                        if let Some(written) = inputs_written.get(input) {
                            input_files.push(written.clone());
                            continue;
                        }
                        let code = is_code(input);
                        let data = result_kind(input) == Some(ResultKind::Table)
                            || split_name(input).1 == "txt";
                        if !code && !data {
                            input_files.push(input.clone());
                            continue;
                        }
                        let limit = if code { CODE_LIMIT } else { INPUT_LIMIT };
                        let Some(from) = live_file(root, input, limit) else {
                            issues.push(issue(ExportIssueKind::InputLeftOut, Some(input.clone())));
                            input_files.push(input.clone());
                            continue;
                        };
                        if code
                            && std::fs::read_to_string(&from)
                                .is_ok_and(|text| !scan(&text, false).is_empty())
                        {
                            issues
                                .push(issue(ExportIssueKind::PossibleSecret, Some(input.clone())));
                        }
                        let (stem, extension) = split_name(input);
                        let to = names.take(
                            if code { "Code" } else { "Source data" },
                            &format!("{label} - {}", file_name(&stem, 80)),
                            &extension,
                        );
                        copies.push(Copy {
                            from,
                            to: to.clone(),
                            sha256: None,
                        });
                        inputs_written.insert(input.clone(), to.clone());
                        input_files.push(to);
                    }
                }
                None => issues.push(issue(
                    ExportIssueKind::SourceUnknown,
                    Some(result.filename.clone()),
                )),
            }
            rows.push(Row {
                item: item.title.clone(),
                exported,
                project_path: result
                    .logical_key
                    .as_deref()
                    .and_then(workspace_path_of)
                    .unwrap_or_default()
                    .to_owned(),
                sha256: result.version.checksum.clone().unwrap_or_default(),
                source,
                code_files,
                input_files,
            });
        }
    }
    ensure!(
        !copies.is_empty(),
        "No figure or table of this paper has a file to export yet"
    );

    let list = match language {
        ExportLanguage::Chinese => "来源清单.csv",
        ExportLanguage::English => "Sources.csv",
    };
    texts.push((list.into(), source_list(&rows, language)));
    texts.push((
        "README.txt".into(),
        read_me(&paper.title, &revision.label, list, language),
    ));
    let files = copies.len() + texts.len();
    let name = file_name(
        &format!(
            "{} - {}",
            file_name(&paper.title, 60),
            file_name(&revision.label, 40)
        ),
        110,
    );
    let parent = parent.to_path_buf();
    let folder = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
        let folder = new_folder(&parent, &name).context("The folder could not be created")?;
        let written = write_files(&folder, &copies, &texts);
        if written.is_err() {
            // Only what this call made is in it.
            std::fs::remove_dir_all(&folder).ok();
        }
        written.map(|()| folder)
    })
    .await??;
    Ok(PaperExport {
        folder,
        items: exported_items.len(),
        files,
        issues,
    })
}

fn write_files(folder: &Path, copies: &[Copy], texts: &[(String, String)]) -> Result<()> {
    let place = |to: &str| -> Result<PathBuf> {
        let path = folder.join(to);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(path)
    };
    for copy in copies {
        let to = place(&copy.to)?;
        std::fs::copy(&copy.from, &to)
            .with_context(|| format!("{} could not be written", copy.to))?;
        if let Some(expected) = &copy.sha256 {
            let written = hash_file(&to, u64::MAX)?.map(|(sha256, _)| sha256);
            ensure!(
                written.as_ref() == Some(expected),
                "{} changed while it was being exported; try again",
                copy.to
            );
        }
    }
    for (to, text) in texts {
        std::fs::write(place(to)?, text).with_context(|| format!("{to} could not be written"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paper_results::{tests::Project, Place};

    fn scan(text: &str, _public: bool) -> Vec<String> {
        if text.contains("SECRET") {
            vec!["credential".into()]
        } else {
            Vec::new()
        }
    }

    async fn export(project: &Project, parent: &Path) -> Result<PaperExport> {
        export_paper(
            &project.store,
            &project.root,
            "draft",
            parent,
            ExportLanguage::English,
            scan,
        )
        .await
    }

    fn files(folder: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut folders = vec![folder.to_path_buf()];
        while let Some(next) = folders.pop() {
            for entry in std::fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let relative = path.strip_prefix(folder).unwrap();
                    found.push(
                        relative
                            .components()
                            .map(|part| part.as_os_str().to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("/"),
                    );
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn names_are_ones_every_file_system_takes() {
        assert_eq!(file_name("T cells: a/b study?", 60), "T cells a b study");
        assert_eq!(file_name("ends with a dot.", 60), "ends with a dot");
        assert_eq!(file_name("con", 60), "_con");
        assert_eq!(file_name("COM1.txt", 60), "_COM1.txt");
        assert_eq!(file_name("???", 60), "untitled");
        assert_eq!(file_name("图 1：生存曲线", 3), "图 1");
        assert_eq!(item_label("Figure 1. Survival by group"), "Figure 1");
        assert_eq!(item_label("Figure 2B"), "Figure 2B");
        let mut names = Names::default();
        assert_eq!(names.take("Code", "A", "py"), "Code/A.py");
        assert_eq!(names.take("Code", "a", "py"), "Code/a (2).py");
    }

    #[test]
    fn a_cell_neither_breaks_the_list_nor_runs_as_a_formula() {
        assert_eq!(
            csv_line(&["a,b".into(), "say \"x\"".into(), "=1+1".into()]),
            "\"a,b\",\"say \"\"x\"\"\",'=1+1\r\n"
        );
    }

    #[tokio::test]
    async fn a_draft_becomes_a_folder_named_like_the_paper() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"a,b\n1,2\n");
        project
            .execute(
                "cell",
                "plot()",
                &["data/counts.csv", "data/raw.bam"],
                &[("figures/a.png", b"png"), ("figures/a.pdf", b"pdf")],
            )
            .await;
        project.write("results/table.csv", b"1,2\n");
        let figure = project
            .place(&["figures/a.png", "figures/a.pdf"], Place::default())
            .await;
        project
            .place(
                &["results/table.csv"],
                Place {
                    item_id: Some(figure),
                    ..Place::default()
                },
            )
            .await;
        project
            .place(&["results/table.csv"], Place::default())
            .await;
        // The paper uses what was put into it, whatever the project has now.
        project.write("figures/a.png", b"drawn again");

        let parent = tempfile_folder();
        let exported = export(&project, &parent).await.unwrap();
        assert_eq!(
            exported.folder.file_name().unwrap().to_string_lossy(),
            "T cells a study - Submission"
        );
        assert_eq!(
            files(&exported.folder),
            [
                "Code/Figure 1 - python 0.py",
                "Figures/Figure 1.pdf",
                "Figures/Figure 1.png",
                "README.txt",
                "Source data/Figure 1 - counts.csv",
                "Source data/Figure 1 - table.csv",
                "Sources.csv",
                "Tables/Table 1.csv",
            ]
        );
        assert_eq!(exported.items, 2);
        assert_eq!(exported.files, 8);
        assert_eq!(
            std::fs::read(exported.folder.join("Figures/Figure 1.png")).unwrap(),
            b"png"
        );
        let list = std::fs::read_to_string(exported.folder.join("Sources.csv")).unwrap();
        assert!(list.contains("figures/a.png"));
        assert!(list.contains("Code/Figure 1 - python 0.py"));
        // Data that is not copied is still named.
        assert!(list.contains("data/raw.bam"));
        // No code is on record for the table, in both places it is used.
        assert!(exported.issues.iter().all(|issue| {
            issue.kind == ExportIssueKind::SourceUnknown
                && issue.file.as_deref() == Some("table.csv")
        }));
        assert_eq!(exported.issues.len(), 2);

        // A second export never touches the first.
        let again = export(&project, &parent).await.unwrap();
        assert_ne!(again.folder, exported.folder);
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn what_needs_a_look_is_reported() {
        let project = Project::new().await;
        project
            .execute(
                "cell",
                "token = 'SECRET'",
                &["data/gone.csv"],
                &[("figures/a.png", b"png")],
            )
            .await;
        project.place(&["figures/a.png"], Place::default()).await;
        crate::paper_results::add_item(&project.store, "draft", "b.png", None, None)
            .await
            .unwrap();
        let parent = tempfile_folder();
        let exported = export(&project, &parent).await.unwrap();
        let issues: Vec<(&str, ExportIssueKind)> = exported
            .issues
            .iter()
            .map(|issue| (issue.item.as_str(), issue.kind))
            .collect();
        assert_eq!(
            issues,
            [
                ("Figure 1", ExportIssueKind::PossibleSecret),
                ("Figure 1", ExportIssueKind::InputLeftOut),
                ("Figure 2", ExportIssueKind::Empty),
            ]
        );
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn source_data_that_changed_since_is_reported_once() {
        let project = Project::new().await;
        project.write("data/counts.csv", b"1,2");
        project
            .execute(
                "cell",
                "plot()",
                &["data/counts.csv"],
                &[("figures/a.png", b"png"), ("figures/a.pdf", b"pdf")],
            )
            .await;
        project
            .place(&["figures/a.png", "figures/a.pdf"], Place::default())
            .await;
        project.write("data/counts.csv", b"3,4");
        let parent = tempfile_folder();
        let exported = export(&project, &parent).await.unwrap();
        assert_eq!(
            exported.issues,
            [ExportIssue {
                kind: ExportIssueKind::InputChanged,
                item: "Figure 1".into(),
                file: Some("data/counts.csv".into()),
            }]
        );
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn a_table_the_code_rewrote_is_not_copied_as_what_it_read() {
        let project = Project::new().await;
        project.write("data/groups.csv", b"a,b");
        project
            .execute(
                "cell",
                "plot()",
                &["data/groups.csv", "results/table.csv"],
                &[("figures/a.png", b"png"), ("results/table.csv", b"1,2")],
            )
            .await;
        project.place(&["figures/a.png"], Place::default()).await;
        let parent = tempfile_folder();
        let exported = export(&project, &parent).await.unwrap();
        let copied: Vec<String> = files(&exported.folder)
            .into_iter()
            .filter(|file| file.starts_with("Source data/"))
            .collect();
        assert_eq!(copied, ["Source data/Figure 1 - groups.csv"]);
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn a_paper_with_nothing_to_export_leaves_no_folder() {
        let project = Project::new().await;
        let parent = tempfile_folder();
        assert!(export(&project, &parent).await.is_err());
        assert!(files(&parent).is_empty());
        assert!(std::fs::read_dir(&parent).unwrap().next().is_none());
        std::fs::remove_dir_all(parent).unwrap();
    }

    fn tempfile_folder() -> PathBuf {
        let folder = std::env::temp_dir().join(format!("wisp_export_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }
}
