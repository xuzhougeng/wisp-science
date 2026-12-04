use std::{io::Write, path::Path};
use wisp_dto::{DocxReviewAction, DocxReviewSelection, DocxReviewSnapshot};
use wisp_tools::docx::review::{inspect_revisions, read_document, resolve_revisions};

pub fn read_at(root: &Path, path: &str, writable: bool) -> Result<DocxReviewSnapshot, String> {
    let real = wisp_tools::safety::validate_file_path(root, path)?;
    let mut snapshot = inspect_revisions(&read_document(&real)?)?;
    snapshot.writable = writable;
    Ok(snapshot)
}

pub fn resolve_at(
    root: &Path,
    path: &str,
    source_sha256: &str,
    selection: &DocxReviewSelection,
    action: DocxReviewAction,
) -> Result<DocxReviewSnapshot, String> {
    let real = wisp_tools::safety::validate_file_path(root, path)?;
    let source = read_document(&real)?;
    let output = resolve_revisions(&source, source_sha256, selection, action)?;
    let mut snapshot = inspect_revisions(&output)?;
    // Retain a content-addressed preimage before atomically replacing the review
    // copy. Fixed hidden directories may not be redirected by symlinks.
    for name in [".wisp", ".wisp/docx-review"] {
        let dir = root.join(name);
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
        let metadata = std::fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err("DOCX backup directory must be a local directory".into());
        }
    }
    // Hash was validated by resolve_revisions; it cannot contain path syntax.
    let backup = root
        .join(".wisp/docx-review")
        .join(format!("{source_sha256}.docx"));
    let mut backup_temp =
        tempfile::NamedTempFile::new_in(backup.parent().unwrap()).map_err(|e| e.to_string())?;
    backup_temp
        .write_all(&source)
        .and_then(|()| backup_temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if let Err(e) = backup_temp.persist_noclobber(&backup) {
        if std::fs::symlink_metadata(&backup)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
            || std::fs::read(&backup).map_err(|e| e.to_string())? != source
        {
            return Err(e.to_string());
        }
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(real.parent().ok_or("Missing parent directory")?)
            .map_err(|e| e.to_string())?;
    temp.as_file()
        .set_permissions(
            std::fs::metadata(&real)
                .map_err(|e| e.to_string())?
                .permissions(),
        )
        .map_err(|e| e.to_string())?;
    temp.write_all(&output)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if read_document(&real)? != source {
        return Err("DOCX changed; refresh before reviewing".into());
    }
    temp.persist(&real).map_err(|e| e.to_string())?;
    snapshot.writable = true;
    Ok(snapshot)
}
