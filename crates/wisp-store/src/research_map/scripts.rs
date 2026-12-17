//! Follow files from registered inputs and back from registered results. A script's statements are
//! current file evidence, never an assertion that this revision ran.
mod python;
mod r;

use super::*;
use crate::research_archive_files::local_file;
use futures_util::TryStreamExt;
use std::collections::{BTreeSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};

struct Site {
    file: String,
    line: usize,
    call_line: Option<usize>,
    // One bit per read. A write has the union of the inputs seen so far
    // in the same control flow, not all reads in the entire script.
    inputs: u128,
}

impl Site {
    fn metadata(&self, path: &str) -> Value {
        json!({
            "origin": "inferred", "basis": "static_analysis", "path": path,
            "script": self.file, "line": self.line, "call_line": self.call_line,
        })
    }
}

#[derive(Default)]
struct Trace {
    script: String,
    reads: BTreeMap<String, Site>,
    writes: BTreeMap<String, Site>,
    active: u128,
}

impl Trace {
    fn record(
        &mut self,
        path: &str,
        write: bool,
        file: &str,
        line: usize,
        call_line: Option<usize>,
    ) {
        let path = path.trim_start_matches("./");
        if path.is_empty()
            || path.contains([':', '\\', '\0'])
            || path.split('/').any(|s| s.is_empty() || s.starts_with('.'))
        {
            return;
        }
        let dest = if write {
            &mut self.writes
        } else {
            &mut self.reads
        };
        if let Some(site) = dest.get_mut(path) {
            if write {
                site.inputs |= self.active;
            } else {
                self.active |= site.inputs;
            }
        } else if dest.len() < u128::BITS as usize {
            let inputs = if write {
                self.active
            } else {
                let bit = 1 << dest.len();
                self.active |= bit;
                bit
            };
            dest.insert(
                path.into(),
                Site {
                    file: file.into(),
                    line,
                    call_line,
                    inputs,
                },
            );
        }
    }
}

fn is_script(path: &str) -> bool {
    path.ends_with(".py") || path.ends_with(".R") || path.ends_with(".r")
}

fn directory(path: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_dir() && !meta.is_symlink()
}

fn sources(root: &Path) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    let mut budget = 4 * 1024 * 1024;
    let mut entries = 0;
    let mut todo = VecDeque::from(["scripts".to_owned()]);
    if directory(&root.join("analysis")) {
        todo.push_back("analysis/scripts".into());
    }
    while let Some(dir) = todo.pop_front() {
        if !directory(&root.join(&dir)) {
            continue;
        }
        let Ok(list) = std::fs::read_dir(root.join(&dir)) else {
            continue;
        };
        for item in list.flatten() {
            entries += 1;
            // A partial index could make a non-unique writer appear unique.
            if entries > 4096 {
                return BTreeMap::new();
            }
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.')
                || matches!(name.as_str(), "__pycache__" | "node_modules" | "venv")
            {
                continue;
            }
            let relative = format!("{dir}/{name}");
            if directory(&item.path()) && dir.matches('/').count() < 5 {
                todo.push_back(relative);
            } else if is_script(&name) {
                let Ok(path) = local_file(root, &relative) else {
                    continue;
                };
                let Ok(file) = std::fs::File::open(path) else {
                    continue;
                };
                let mut text = String::new();
                if file.take(262_145).read_to_string(&mut text).is_err() || text.len() > 262_144 {
                    continue;
                }
                if text.len() > budget || result.len() >= 128 {
                    return BTreeMap::new();
                }
                budget -= text.len();
                result.insert(relative, text);
            }
        }
    }
    result
}

struct Evidence {
    traces: Vec<Trace>,
    // Unambiguous file names, used only for a conversation reference.
    names: HashMap<String, String>,
}

fn inspect(root: PathBuf) -> Evidence {
    let sources = sources(&root);
    let mut names = HashMap::new();
    for path in sources.keys() {
        let name = path.rsplit('/').next().unwrap_or(path);
        names
            .entry(name.to_owned())
            .and_modify(|v: &mut String| v.clear())
            .or_insert_with(|| path.clone());
    }
    let (python, r) = sources
        .into_iter()
        .partition(|(path, _)| path.ends_with(".py"));
    let mut traces = python::analyze(python);
    traces.extend(r::analyze(r));
    for trace in &mut traces {
        trace
            .reads
            .retain(|path, _| !trace.writes.contains_key(path) && local_file(&root, path).is_ok());
        trace
            .writes
            .retain(|path, _| local_file(&root, path).is_ok());
    }
    Evidence { traces, names }
}

/// One place where a script of the project opens a file, as its source reads
/// now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFile {
    pub path: String,
    /// The file that holds the call: the script itself or one it sources.
    pub file: String,
    pub line: usize,
    /// The line of the script that leads there, when the call is in another
    /// file.
    pub call_line: Option<usize>,
}

/// What one script of the project reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFiles {
    pub script: String,
    pub reads: Vec<ScriptFile>,
    /// Each with the files read before it in the same flow of the script.
    pub writes: Vec<(ScriptFile, Vec<String>)>,
}

/// What the project's Python and R scripts read and write, taken from their
/// source as it is now and without running them: what the relationship view
/// draws its inferred lines from. Nothing here says that a script ran, or ran
/// as it reads now.
///
/// A script that writes no file is left out, and so is everything when the
/// project has more or larger scripts than are read: half an index could make
/// a file look as if only one script wrote it. Reads files; call it off the
/// async runtime.
pub fn script_files(root: &Path) -> Vec<ScriptFiles> {
    let place = |path: &str, site: &Site| ScriptFile {
        path: path.to_owned(),
        file: site.file.clone(),
        line: site.line,
        call_line: site.call_line,
    };
    inspect(root.to_path_buf())
        .traces
        .into_iter()
        .map(|trace| ScriptFiles {
            reads: trace
                .reads
                .iter()
                .map(|(path, site)| place(path, site))
                .collect(),
            writes: trace
                .writes
                .iter()
                .map(|(path, site)| {
                    let before = trace
                        .reads
                        .iter()
                        .filter(|(_, read)| read.inputs & site.inputs != 0)
                        .map(|(input, _)| input.clone())
                        .collect();
                    (place(path, site), before)
                })
                .collect(),
            script: trace.script,
        })
        .collect()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn file_node(map: &mut Map<'_>, files: &Files, path: &str) -> Option<String> {
    let key = path_key(path);
    if let Some(versions) = files.paths.get(&key) {
        let first = &versions.first()?.node;
        return versions
            .iter()
            .all(|v| v.node == *first)
            .then(|| first.clone());
    }
    if files.assets.contains_key(&key) {
        return files.asset(path).map(str::to_owned);
    }
    let id = format!("workspace:{key}");
    map.node(
        &id,
        Kind::DataAsset,
        basename(path),
        path,
        0,
        json!({"workspace_file":true}),
    );
    Some(id)
}

impl Evidence {
    fn project(&self, map: &mut Map<'_>, files: &Files) -> BTreeMap<String, String> {
        let mut writers: HashMap<String, Vec<(&Trace, &Site, &str)>> = HashMap::new();
        for trace in &self.traces {
            for (path, site) in &trace.writes {
                writers
                    .entry(path_key(path))
                    .or_default()
                    .push((trace, site, path));
            }
        }
        // A project can have data assets with no registered outputs yet.
        // First discover reachable outputs, then follow their other inputs
        // upstream without fanning out from unrelated co-inputs.
        let mut readers: HashMap<String, Vec<(&Trace, u128)>> = HashMap::new();
        for trace in &self.traces {
            for (input, site) in &trace.reads {
                readers
                    .entry(path_key(input))
                    .or_default()
                    .push((trace, site.inputs));
            }
        }
        let mut targets = BTreeSet::new();
        let mut forward: VecDeque<_> = files
            .assets
            .keys()
            .filter(|key| files.asset(key).is_some())
            .cloned()
            .collect();
        while let Some(key) = forward.pop_front() {
            for &(trace, bit) in readers.get(&key).into_iter().flatten() {
                for (path, site) in &trace.writes {
                    if site.inputs & bit == 0 {
                        continue;
                    }
                    let output = path_key(path);
                    if writers[&output].len() == 1 && targets.insert(output.clone()) {
                        forward.push_back(output);
                    }
                }
            }
        }
        targets.extend(files.paths.keys().cloned());
        let mut queue = VecDeque::from_iter(targets);
        let mut scripts = BTreeMap::new();
        let mut seen = HashSet::new();
        let mut linked = HashSet::new();
        while let Some(key) = queue.pop_front() {
            if !seen.insert(key.clone()) {
                continue;
            }
            let Some([(trace, site, path)]) = writers.get(&key).map(Vec::as_slice) else {
                continue;
            };
            let Some(target) = file_node(map, files, path) else {
                continue;
            };
            let id = format!("script:{}", path_key(&trace.script));
            let name = basename(&trace.script);
            let title = if self.names.get(name).is_some_and(String::is_empty) {
                trace
                    .script
                    .strip_prefix("analysis/scripts/")
                    .or_else(|| trace.script.strip_prefix("scripts/"))
                    .unwrap_or(&trace.script)
            } else {
                name
            };
            map.node(
                &id,
                Kind::Script,
                title,
                &trace.script,
                0,
                json!({"language": if trace.script.ends_with(".py") {"Python"} else {"R"}}),
            );
            scripts.insert(trace.script.clone(), id.clone());
            let mut inputs = Vec::new();
            for (input, read) in &trace.reads {
                if read.inputs & site.inputs == 0 {
                    continue;
                }
                let Some(source) = file_node(map, files, input) else {
                    continue;
                };
                if linked.insert((&trace.script, input)) {
                    map.link(&source, &id, "script_reads", 0, read.metadata(input));
                    queue.push_back(path_key(input));
                }
                inputs.push(source);
            }
            let mut data = site.metadata(path);
            data["input_ids"] = json!(inputs);
            map.link(&id, &target, "script_writes", 0, data);
        }
        scripts
    }
}

impl Store {
    pub(super) async fn map_scripts(
        &self,
        map: &mut Map<'_>,
        files: &Files,
        sessions: &HashMap<String, Session>,
    ) -> Result<()> {
        if files.paths.is_empty() && files.assets.is_empty() {
            return Ok(());
        }
        let Some((_, dir)) = self.get_project(map.project).await? else {
            return Ok(());
        };
        let root = PathBuf::from(dir);
        if !root.is_absolute() {
            return Ok(());
        }
        let Ok(evidence) = tokio::task::spawn_blocking(move || inspect(root)).await else {
            return Ok(());
        };
        let scripts = evidence.project(map, files);
        if scripts.is_empty() {
            return Ok(());
        }
        // An external agent may have no execution_log entries at all. A tool
        // argument is a reference, not a successful execution or an output.
        let mut rows = sqlx::query(
            "SELECT m.frame_id,m.seq,m.ts,m.tool_calls FROM messages m
            JOIN frames f ON f.id=m.frame_id WHERE f.project_id=? AND f.exploration_id IS NULL
            AND m.role='assistant' AND m.tool_calls IS NOT NULL AND length(m.tool_calls)<=262144
            AND (instr(m.tool_calls,'.py')>0 OR instr(m.tool_calls,'.R')>0 OR instr(m.tool_calls,'.r')>0)
            ORDER BY m.ts DESC,m.seq DESC,m.id LIMIT 2000",
        )
        .bind(map.project)
        .fetch(&self.pool);
        let mut seen = HashSet::new();
        let mut remaining = 16 * 1024 * 1024usize;
        while let Some(row) = rows.try_next().await? {
            let raw: &str = row.try_get("tool_calls")?;
            let Some(bytes) = remaining.checked_sub(raw.len()) else {
                break;
            };
            remaining = bytes;
            let frame: &str = row.try_get("frame_id")?;
            let Ok(calls) = serde_json::from_str::<Vec<Value>>(raw) else {
                continue;
            };
            for call in calls {
                let func = &call["function"];
                if !matches!(
                    func["name"].as_str(),
                    Some(
                        "exec"
                            | "shell"
                            | "execute"
                            | "run_in_context"
                            | "exec_command"
                            | "apply_patch"
                            | "write"
                            | "edit"
                    )
                ) {
                    continue;
                }
                let args = match &func["arguments"] {
                    Value::String(raw) => metadata(raw),
                    v => v.clone(),
                };
                for value in ["input", "cmd", "command", "path"]
                    .into_iter()
                    .filter_map(|k| args[k].as_str())
                {
                    for token in value
                        .split(|c: char| c.is_whitespace() || "'\"`(),;=".contains(c))
                        .filter(|s| is_script(s))
                    {
                        let normalized = token.replace('\\', "/");
                        let relative = normalized.trim_start_matches("./");
                        let path = evidence
                            .names
                            .get(relative)
                            .map(String::as_str)
                            .unwrap_or(relative);
                        let Some(script) = scripts.get(path) else {
                            continue;
                        };
                        if !seen.insert((frame.to_owned(), script.clone())) {
                            continue;
                        }
                        let session = session_node(map, sessions, frame);
                        map.link(&session,script,"script_reference",row.try_get("ts")?,
                            json!({"origin":"inferred","basis":"tool_argument","seq":row.try_get::<i64,_>("seq")?}));
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripts_of_a_project_say_what_they_read_and_write() {
        let root = std::env::temp_dir().join(format!("wisp_script_files_{}", uuid::Uuid::new_v4()));
        for folder in ["scripts", "data", "results", "figures"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        // Only a file that is there counts, as in the relationship view.
        for file in [
            "data/counts.csv",
            "data/groups.csv",
            "results/fit.csv",
            "figures/a.png",
        ] {
            std::fs::write(root.join(file), "x").unwrap();
        }
        std::fs::write(
            root.join("scripts/fit.py"),
            "import pandas as pd\n\
             counts = pd.read_csv('data/counts.csv')\n\
             counts.to_csv('results/fit.csv')\n\
             groups = pd.read_csv('data/groups.csv')\n",
        )
        .unwrap();
        std::fs::write(
            root.join("scripts/plot.R"),
            "fit <- read.csv('results/fit.csv')\n\
             ggsave('figures/a.png')\n\
             ggsave('figures/missing.png')\n",
        )
        .unwrap();
        // It writes nothing, so it says nothing.
        std::fs::write(
            root.join("scripts/look.py"),
            "pd.read_csv('data/counts.csv')\n",
        )
        .unwrap();

        let mut files = script_files(&root);
        files.sort_by(|a, b| a.script.cmp(&b.script));
        assert_eq!(files.len(), 2, "{files:?}");

        let fit = &files[0];
        assert_eq!(fit.script, "scripts/fit.py");
        let read: Vec<(&str, usize)> = fit
            .reads
            .iter()
            .map(|file| (file.path.as_str(), file.line))
            .collect();
        assert_eq!(read, [("data/counts.csv", 2), ("data/groups.csv", 4)]);
        // The table was written before the groups were read.
        let (written, before) = &fit.writes[0];
        assert_eq!(
            (written.path.as_str(), written.line),
            ("results/fit.csv", 3)
        );
        assert_eq!(written.file, "scripts/fit.py");
        assert_eq!(before, &["data/counts.csv"]);

        let plot = &files[1];
        assert_eq!(plot.script, "scripts/plot.R");
        assert_eq!(plot.writes.len(), 1);
        assert_eq!(plot.writes[0].0.path, "figures/a.png");
        assert_eq!(plot.writes[0].1, ["results/fit.csv"]);
        std::fs::remove_dir_all(&root).ok();
    }
}
