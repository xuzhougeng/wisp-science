//! Where a file came from: which tool call wrote it, with what code, in
//! which conversation, and what it read to do so.
//!
//! Each tool call that reports what it did is kept in the store's
//! execution log when its turn ends, with paths written the way the Files
//! tab names them. Looking a file up reads that log back. The table is the
//! one the WebView desktop fills and reads.

use std::path::{Component, Path};

use wisp_core::provenance::ProvenanceRecord;
use wisp_store::{ExecLog, Store};

/// As much of a call's code and of its output as is kept.
const SOURCE_LIMIT: usize = 64 * 1024;
const OUTPUT_LIMIT: usize = 16 * 1024;

/// The call that last wrote a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileOrigin {
    /// The conversation it was made in.
    pub session: String,
    pub title: String,
    pub tool: String,
    pub language: String,
    /// The code or command that was run.
    pub source: String,
    /// Project files the call read, as far as it said.
    pub read: Vec<String>,
    /// Inputs an earlier cell of this same conversation wrote.
    pub upstream: Vec<String>,
    pub cell_index: i64,
    /// Package inventory attached to this particular call, if recorded.
    pub environment: Option<wisp_dto::ProvEnv>,
    /// What the call printed, as much as is kept: the WebView's Log of the
    /// file's provenance.
    pub output: String,
}

/// A path a tool reported, as the project names it: relative to the
/// project's folder with `/` between the parts. A path outside the
/// project, or one that climbs out of it, is not the project's to name.
pub(crate) fn relative(root: &Path, path: &str) -> Option<String> {
    let path = Path::new(path.trim());
    let inside = match path.is_absolute() {
        true => path.strip_prefix(root).ok()?,
        false => path,
    };
    let mut parts = Vec::new();
    for part in inside.components() {
        match part {
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn clipped(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[… cut]", &text[..end])
}

/// Keeps what a turn's tool calls reported. A call with no code to show
/// and nothing written is not worth a row.
pub(crate) async fn record(
    store: &Store,
    frame: &str,
    root: &Path,
    records: Vec<ProvenanceRecord>,
) -> anyhow::Result<()> {
    // Reported paths are compared with the folder's real path.
    let root = tokio::fs::canonicalize(root)
        .await
        .unwrap_or_else(|_| root.to_path_buf());
    let mut cell = store.next_cell_index(frame).await?;
    for record in records {
        let named = |paths: &[String]| -> Vec<String> {
            let mut named: Vec<String> = paths
                .iter()
                .filter_map(|path| relative(&root, path))
                .collect();
            named.sort();
            named.dedup();
            named
        };
        let files_written = named(&record.files_written);
        if record.source.trim().is_empty() && files_written.is_empty() {
            continue;
        }
        let env_hash = match &record.environment {
            Some(environment) => Some(store.record_runtime_packages(environment).await?),
            None => None,
        };
        store
            .insert_execution_log(&ExecLog {
                id: uuid::Uuid::new_v4().to_string(),
                frame_id: frame.to_owned(),
                cell_index: cell,
                tool: record.tool.clone(),
                language: record.language.clone(),
                source: clipped(&record.source, SOURCE_LIMIT),
                stdout: clipped(&record.output, OUTPUT_LIMIT),
                stderr: String::new(),
                exit_status: if record.success { "ok" } else { "error" }.into(),
                wall_s: None,
                files_written,
                files_read: named(&record.files_read),
                env_hash,
            })
            .await?;
        cell += 1;
    }
    Ok(())
}

/// The call that last wrote `path` in one of `frames`, looked for in that
/// order: the conversation that is open first, then the project's others.
pub(crate) async fn find(
    store: &Store,
    frames: &[String],
    path: &str,
    before: Option<i64>,
) -> anyhow::Result<Option<FileOrigin>> {
    for frame in frames {
        // A file a failed call left behind is still that call's doing.
        if let Some(found) = store.find_provenance_before(frame, path, before).await? {
            let environment = match found.env_hash.as_deref() {
                Some(hash) => store.get_env_snapshot(hash).await?.and_then(|(name, raw)| {
                    let packages = serde_json::from_str(&raw).ok()?;
                    Some(wisp_dto::ProvEnv { name, packages })
                }),
                None => None,
            };
            let mut upstream = Vec::new();
            if !found.files_read.is_empty() {
                let written = store
                    .frame_written_paths_before(frame, Some(found.cell_index))
                    .await?;
                upstream.extend(
                    found
                        .files_read
                        .iter()
                        .filter(|p| written.contains(*p))
                        .cloned(),
                );
            }
            return Ok(Some(FileOrigin {
                session: frame.clone(),
                title: store.session_title(frame).await?.unwrap_or_default(),
                tool: found.tool,
                language: found.language,
                source: found.source,
                upstream,
                cell_index: found.cell_index,
                environment,
                read: found.files_read,
                output: found.stdout,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_path_is_named_the_way_the_project_names_it() {
        let root = Path::new("/work/lab");
        assert_eq!(
            relative(root, "/work/lab/results/counts.csv").as_deref(),
            Some("results/counts.csv")
        );
        assert_eq!(
            relative(root, "./results/counts.csv").as_deref(),
            Some("results/counts.csv")
        );
        assert_eq!(
            relative(root, " figs/a.png ").as_deref(),
            Some("figs/a.png")
        );
        // Outside the project, climbing out of it, or no path at all.
        assert_eq!(relative(root, "/etc/passwd"), None);
        assert_eq!(relative(root, "../other/x.csv"), None);
        assert_eq!(relative(root, "results/../../x"), None);
        assert_eq!(relative(root, "/work/lab"), None);
        assert_eq!(relative(root, ""), None);
    }

    #[test]
    fn long_code_is_cut_on_a_character() {
        assert_eq!(clipped("short", 10), "short");
        let cut = clipped(&"é".repeat(10), 5);
        assert_eq!(cut, "éé\n[… cut]");
    }
}
