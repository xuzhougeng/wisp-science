//! The content a conversation's execution left in the files it wrote, and of
//! the files it read to make them.
//!
//! The execution log names the files a call wrote and read. The checksums
//! tell, once a file was written again, which call made the copy a paper
//! uses, and whether what that call read has changed since. A file between two
//! steps, such as a model or a script, needs them as much as the figure: they
//! show that the next step read what this one left.
//!
//! Files are only read here, never copied. One without a checksum, for being
//! too large for instance, is traced by its path and never counts as verified.

use crate::paper_results::is_result_path;
use std::path::Path;
use wisp_store::{ExecutionFile, Store};
pub use wisp_tools::content::hash_file;
use wisp_tools::content::{self, FileContent, TOTAL_LIMIT};
use wisp_tools::RuntimeEnvironment;

fn kept(files: Vec<FileContent>) -> Vec<ExecutionFile> {
    files
        .into_iter()
        .filter_map(|file| {
            Some(ExecutionFile {
                path: file.path,
                sha256: file.sha256,
                size_bytes: i64::try_from(file.size_bytes).ok()?,
            })
        })
        .collect()
}

fn checksums<'a>(
    root: &Path,
    paths: impl Iterator<Item = &'a String>,
    total: u64,
) -> Vec<ExecutionFile> {
    kept(content::checksums(root, paths, total))
}

/// The content an execution left in the files it wrote, and the content of
/// what it read to make them.
#[derive(Debug, Default)]
pub struct ExecutionFiles {
    pub outputs: Vec<ExecutionFile>,
    pub inputs: Vec<ExecutionFile>,
}

/// The checksums of the files in `written`, now, and of those in `read`. The
/// figures and tables come first, so that the files beside them never use up
/// the limits. An execution that wrote nothing keeps neither. What a file in
/// both held when it was read is gone by now, so it is no input here.
pub fn measure(root: &Path, written: &[String], read: &[String]) -> ExecutionFiles {
    if written.is_empty() {
        return ExecutionFiles::default();
    }
    let (results, others): (Vec<_>, Vec<_>) = written.iter().partition(|path| is_result_path(path));
    ExecutionFiles {
        outputs: checksums(root, results.into_iter().chain(others), TOTAL_LIMIT),
        inputs: checksums(
            root,
            read.iter().filter(|path| !written.contains(path)),
            TOTAL_LIMIT,
        ),
    }
}

/// [`measure`] away from the async threads. `before` is what the files that the
/// execution read and then wrote again held when it read them.
pub async fn measure_in_background(
    root: &Path,
    written: &[String],
    read: &[String],
    before: &[FileContent],
) -> ExecutionFiles {
    if written.is_empty() {
        return ExecutionFiles::default();
    }
    let (root, written, read) = (root.to_path_buf(), written.to_vec(), read.to_vec());
    let mut files = tokio::task::spawn_blocking(move || measure(&root, &written, &read))
        .await
        .unwrap_or_default();
    files.inputs.extend(kept(before.to_vec()));
    files
}

/// Keeps what a call took from the memory of its session with its execution
/// record, so that a figure made from what an earlier call loaded can be
/// followed back to that call.
pub async fn keep_session(
    store: &Store,
    execution_id: &str,
    session: Option<&wisp_tools::SessionNames>,
) {
    let Some(session) = session else {
        return;
    };
    let kept = async {
        let session = serde_json::to_value(session)?;
        store.record_execution_session(execution_id, &session).await
    };
    if let Err(error) = kept.await {
        tracing::warn!("what {execution_id} took from its session was not kept: {error}");
    }
}

/// Keeps the environment an interpreter reported for its code and names it for
/// the execution record.
pub async fn keep_environment(
    store: &Store,
    environment: Option<&RuntimeEnvironment>,
) -> Option<String> {
    let environment = environment?;
    let language = match environment.language.as_str() {
        "python" => "Python",
        "r" => "R",
        other => other,
    };
    let name = format!("{language} {}", environment.version);
    let kept = async {
        let snapshot = serde_json::to_value(environment)?;
        store.record_env_snapshot(Some(&name), &snapshot).await
    };
    match kept.await {
        Ok(hash) => Some(hash),
        Err(error) => {
            tracing::warn!("execution environment was not kept: {error}");
            None
        }
    }
}

/// Keeps `files` with the recorded execution. A failure only costs
/// precision later, so it never fails the turn.
pub async fn keep(store: &Store, execution_id: &str, files: &ExecutionFiles) {
    let kept = async {
        store
            .record_execution_outputs(execution_id, &files.outputs)
            .await?;
        store
            .record_execution_inputs(execution_id, &files.inputs)
            .await
    };
    if let Err(error) = kept.await {
        tracing::warn!("execution file checksums were not kept: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_tools::content::{COUNT_LIMIT, SIZE_LIMIT};

    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("wisp_outputs_{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn write(&self, names: &[&str]) {
            for name in names {
                std::fs::write(self.0.join(name), name).unwrap();
            }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn names(files: &[ExecutionFile]) -> Vec<&str> {
        files.iter().map(|file| file.path.as_str()).collect()
    }

    #[test]
    fn a_call_keeps_what_it_left_in_every_file_and_what_it_read() {
        let folder = Folder::new();
        folder.write(&["a.png", "counts.csv", "model.rds", "cells.h5ad", "fit.R"]);
        let read = paths(&["counts.csv", "gone.csv", "a.png"]);
        let drawn = measure(&folder.0, &paths(&["a.png"]), &read);
        assert_eq!(names(&drawn.outputs), ["a.png"]);
        assert_eq!(names(&drawn.inputs), ["counts.csv"]);
        // A file between two steps counts like a figure.
        let fitted = measure(
            &folder.0,
            &paths(&["cells.h5ad", "fit.R", "model.rds"]),
            &read,
        );
        assert_eq!(names(&fitted.outputs), ["cells.h5ad", "fit.R", "model.rds"]);
        assert_eq!(names(&fitted.inputs), ["counts.csv", "a.png"]);
        let none = measure(&folder.0, &[], &read);
        assert!(none.outputs.is_empty() && none.inputs.is_empty());
    }

    #[test]
    fn a_file_over_the_limit_has_no_checksum() {
        let folder = Folder::new();
        folder.write(&["counts.csv"]);
        // Takes no space on disk, and is turned down before it is read.
        std::fs::File::create(folder.0.join("cells.h5ad"))
            .unwrap()
            .set_len(SIZE_LIMIT + 1)
            .unwrap();
        let made = measure(&folder.0, &paths(&["cells.h5ad"]), &paths(&["counts.csv"]));
        assert!(made.outputs.is_empty());
        // The step itself is still on record with what it read.
        assert_eq!(names(&made.inputs), ["counts.csv"]);
    }

    #[test]
    fn figures_and_tables_are_measured_before_the_files_beside_them() {
        let folder = Folder::new();
        let mut written: Vec<String> = (0..COUNT_LIMIT).map(|at| format!("{at:03}.rds")).collect();
        written.push("z.png".into());
        for name in &written {
            folder.write(&[name]);
        }
        let made = measure(&folder.0, &written, &[]);
        assert_eq!(made.outputs.len(), COUNT_LIMIT);
        assert_eq!(made.outputs[0].path, "z.png");
    }

    #[test]
    fn one_call_hashes_only_so_much() {
        let folder = Folder::new();
        folder.write(&["first.rds", "second.rds", "c.rds"]);
        let written = paths(&["first.rds", "second.rds", "c.rds"]);
        // Each holds its own name: room for the first and the last.
        let kept = checksums(&folder.0, written.iter(), 14);
        assert_eq!(names(&kept), ["first.rds", "c.rds"]);
    }
}
