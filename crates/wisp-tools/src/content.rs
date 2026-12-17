//! The content of project files, told by its checksum. Files are only read
//! here, never copied.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// A larger output is traced by its path alone, and a larger input is never
/// compared.
pub const SIZE_LIMIT: u64 = 64 * 1024 * 1024;
/// A call that writes or reads hundreds of files keeps this many checksums of
/// each.
pub const COUNT_LIMIT: usize = 100;
/// The bytes hashed of what one call wrote, and again of what it read. The
/// calls of a conversation are measured one after another, so a slow one would
/// have the next measured after its files may have changed again.
pub const TOTAL_LIMIT: u64 = 1024 * 1024 * 1024;

/// What a project file held at some moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileContent {
    /// Project-relative.
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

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
    Ok((size <= limit).then(|| (format!("{:x}", digest.finalize()), size)))
}

/// The checksums of `paths` as they are now, reading at most `total` bytes. A
/// file that no longer fits is passed over for a smaller one after it.
pub fn checksums<'a>(
    root: &Path,
    paths: impl Iterator<Item = &'a String>,
    mut total: u64,
) -> Vec<FileContent> {
    paths
        .take(COUNT_LIMIT)
        .filter_map(|path| {
            let file = crate::safety::resolve_under_root(root, path).ok()?;
            let (sha256, size_bytes) = hash_file(&file, SIZE_LIMIT.min(total)).ok()??;
            total -= size_bytes;
            Some(FileContent {
                path: path.clone(),
                sha256,
                size_bytes,
            })
        })
        .collect()
}
