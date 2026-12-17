//! The content a conversation's execution left in the result files it wrote,
//! and of the files it read to make them.
//!
//! The execution log names the files a call wrote and read. The checksums
//! tell, once a file was written again, which call made the copy a paper
//! uses, and whether what that call read has changed since.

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

/// The checksums of `paths` as they are now.
fn checksums<'a>(root: &Path, paths: impl Iterator<Item = &'a String>) -> Vec<ExecutionFile> {
    paths
        .take(COUNT_LIMIT)
        .filter_map(|path| {
            let file = wisp_tools::safety::resolve_under_root(root, path).ok()?;
            let (sha256, size) = hash_file(&file, SIZE_LIMIT).ok()??;
            Some(ExecutionFile {
                path: path.clone(),
                sha256,
                size_bytes: i64::try_from(size).ok()?,
            })
        })
        .collect()
}

/// The content an execution left in its figures and tables, and the content
/// of what it read to make them.
#[derive(Debug, Default)]
pub struct ExecutionFiles {
    pub outputs: Vec<ExecutionFile>,
    pub inputs: Vec<ExecutionFile>,
}

/// The checksums of the figures and tables among `written`, now, and of the
/// files in `read`. An execution that left no figure or table keeps neither.
pub fn measure(root: &Path, written: &[String], read: &[String]) -> ExecutionFiles {
    let outputs = checksums(root, written.iter().filter(|path| is_result_path(path)));
    let inputs = if outputs.is_empty() {
        Vec::new()
    } else {
        checksums(root, read.iter().filter(|path| !written.contains(path)))
    };
    ExecutionFiles { outputs, inputs }
}

/// [`measure`] away from the async threads.
pub async fn measure_in_background(
    root: &Path,
    written: &[String],
    read: &[String],
) -> ExecutionFiles {
    if !written.iter().any(|path| is_result_path(path)) {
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
