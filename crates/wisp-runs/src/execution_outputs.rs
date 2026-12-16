//! The content a conversation's execution left in the result files it wrote.
//!
//! The execution log names the files a call wrote. Their checksums tell,
//! once a file was written again, which call made the copy a paper uses.

use crate::paper_results::is_result_path;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use wisp_store::{ExecutionOutput, Store};

/// A larger file is traced by its path alone.
const SIZE_LIMIT: u64 = 64 * 1024 * 1024;
/// A call that writes hundreds of figures keeps this many checksums.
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

/// The checksums of the figures and tables among `written`, now.
pub fn measure(root: &Path, written: &[String]) -> Vec<ExecutionOutput> {
    written
        .iter()
        .filter(|path| is_result_path(path))
        .take(COUNT_LIMIT)
        .filter_map(|path| {
            let file = wisp_tools::safety::resolve_under_root(root, path).ok()?;
            let (sha256, size) = hash_file(&file, SIZE_LIMIT).ok()??;
            Some(ExecutionOutput {
                path: path.clone(),
                sha256,
                size_bytes: i64::try_from(size).ok()?,
            })
        })
        .collect()
}

/// [`measure`] away from the async threads.
pub async fn measure_in_background(root: &Path, written: &[String]) -> Vec<ExecutionOutput> {
    if !written.iter().any(|path| is_result_path(path)) {
        return Vec::new();
    }
    let (root, written) = (root.to_path_buf(), written.to_vec());
    tokio::task::spawn_blocking(move || measure(&root, &written))
        .await
        .unwrap_or_default()
}

/// Keeps `outputs` with the recorded execution. A failure only costs
/// precision later, so it never fails the turn.
pub async fn keep(store: &Store, execution_id: &str, outputs: &[ExecutionOutput]) {
    if let Err(error) = store.record_execution_outputs(execution_id, outputs).await {
        tracing::warn!("execution output checksums were not kept: {error}");
    }
}
