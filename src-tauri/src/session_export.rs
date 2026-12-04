use super::AppState;
use tauri::{AppHandle, State};
use wisp_app::session_archive::zip_component;
pub(crate) use wisp_app::session_export::{
    artifact_provenance_for_path, prepare_session_export, write_session_export, ArtifactProvenance,
    PreparedSessionExport,
};
use wisp_dto::ProvPkg as PipPkg;

fn parse_pip_list(json: &str) -> Vec<PipPkg> {
    serde_json::from_str::<Vec<PipPkg>>(json).unwrap_or_default()
}

/// Capture the kernel venv's package list once; store it hashed; return the hash.
/// Non-fatal: any failure returns `None` and the Environment panel shows "unavailable".
pub(super) async fn capture_env(
    store: &wisp_store::Store,
    app_data: &std::path::Path,
) -> Option<String> {
    let venv = app_data.join("python").join(".venv");
    let python = wisp_runtime::PythonEnv { venv }.python();
    let uv = wisp_runtime::PythonEnv::find_uv()?;
    let mut command = tokio::process::Command::new(&uv);
    command
        .args(["pip", "list", "--format=json", "--python"])
        .arg(&python);
    wisp_tools::process::hide_console_async(&mut command);
    let out = command.output().await.ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let json = String::from_utf8_lossy(&out.stdout).into_owned();
    let packages = parse_pip_list(&json);
    if packages.is_empty() {
        return None;
    }
    let packages_json = serde_json::to_string(&packages).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&packages_json, &mut h);
    let hash = format!("{:016x}", std::hash::Hasher::finish(&h));
    store
        .record_env_snapshot(&hash, Some("kernel"), &packages_json)
        .await
        .ok()?;
    Some(hash)
}

/// Provenance for a produced artifact, addressed by workspace path. `None` when the
/// path has no recorded producing cell (uploads, pre-feature figures) → empty modal.
#[tauri::command]
pub(super) async fn get_artifact_provenance(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: Option<String>,
    path: String,
) -> Result<Option<ArtifactProvenance>, String> {
    let frame_id = match session_id.as_deref().filter(|s| !s.is_empty()) {
        Some(id) => Some(id.to_string()),
        None => state.active_frame(window.label()),
    };
    let Some(fid) = frame_id else { return Ok(None) };
    let ap = state.require_active(window.label())?;
    artifact_provenance_for_path(&state.store, &fid, &ap.root, &path).await
}

#[tauri::command]
pub(super) async fn export_session(
    app: AppHandle,
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: String,
    artifact_paths: Vec<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let project = state.require_active(window.label())?;
    crate::native_conversations::require_owner(&state.store, &project.id, &session_id).await?;
    let prepared = prepare_session_export(
        &state.store,
        &project.root,
        &session_id,
        artifact_paths,
        true,
    )
    .await?;
    let default_name = format!("wisp-session-{}.zip", zip_component(&session_id));
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_file_name(&default_name)
        .save_file(move |path| {
            let _ = tx.send(path);
        });
    let Some(destination) = rx.await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let destination = std::path::PathBuf::from(destination.to_string());
    write_session_export(prepared, destination.clone()).await?;
    Ok(Some(destination.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_pip_list_reads_name_version() {
        let json = r#"[{"name":"numpy","version":"1.26.0"},{"name":"pandas","version":"2.2.0"}]"#;
        let pkgs = parse_pip_list(json);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "numpy");
        assert_eq!(pkgs[1].version, "2.2.0");
        assert!(parse_pip_list("not json").is_empty());
    }
}
