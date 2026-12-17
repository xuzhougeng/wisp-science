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
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use wisp_store::{ExecutionFile, Store};
use wisp_tools::RuntimeEnvironment;

/// A larger output is traced by its path alone, and a larger input is never
/// compared.
const SIZE_LIMIT: u64 = 64 * 1024 * 1024;
/// A call that writes or reads hundreds of files keeps this many checksums of
/// each.
const COUNT_LIMIT: usize = 100;
/// The bytes hashed of what one call wrote, and again of what it read. The
/// calls of a conversation are measured one after another, so a slow one would
/// have the next measured after its files may have changed again.
const TOTAL_LIMIT: u64 = 1024 * 1024 * 1024;

/// The SHA-256 and size of `path`, unless it is over `limit` bytes.
pub fn hash_file(path: &Path, limit: u64) -> std::io::Result<Option<(String, u64)>> {
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Ok(None);
    }
    // The file may still be growing.
    let mut input = file.take(limit.saturating_add(1));
    let mut digest = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = vec![0_u8; 128 * 1024];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        digest.update(&buffer[..read]);
    }
    Ok((size <= limit).then(|| (hex::encode(digest.finalize()), size)))
}

/// The checksums of `paths` as they are now, reading at most `total` bytes. A
/// file that no longer fits is passed over for a smaller one after it.
fn checksums<'a>(
    root: &Path,
    paths: impl Iterator<Item = &'a String>,
    mut total: u64,
) -> Vec<ExecutionFile> {
    paths
        .take(COUNT_LIMIT)
        .filter_map(|path| {
            let file = wisp_tools::safety::resolve_under_root(root, path).ok()?;
            let (sha256, size) = hash_file(&file, SIZE_LIMIT.min(total)).ok()??;
            total -= size;
            Some(ExecutionFile {
                path: path.clone(),
                sha256,
                size_bytes: i64::try_from(size).ok()?,
            })
        })
        .collect()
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
/// the limits. An execution that wrote nothing keeps neither.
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

/// [`measure`] away from the async threads.
pub async fn measure_in_background(
    root: &Path,
    written: &[String],
    read: &[String],
) -> ExecutionFiles {
    if written.is_empty() {
        return ExecutionFiles::default();
    }
    let (root, written, read) = (root.to_path_buf(), written.to_vec(), read.to_vec());
    tokio::task::spawn_blocking(move || measure(&root, &written, &read))
        .await
        .unwrap_or_default()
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
