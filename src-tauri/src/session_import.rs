//! WebView picker and host activity guards for a Wisp conversation archive.
use super::{models, AppState};
use std::path::PathBuf;
use tauri::{AppHandle, State};
pub(crate) use wisp_app::session_archive::project_import_key;
use wisp_app::session_archive::{
    apply_prepared_archive, existing_import, prepare_archive, preview_archive, validate_review,
    PreparedArchive,
};

/// Every import that may update an existing conversation holds its workflow
/// lock, so it never rewrites a running or queued conversation.
pub(crate) async fn lock_import_target(
    state: &AppState,
    project: &str,
    existing: Option<&str>,
) -> Result<
    Option<(
        std::sync::Arc<crate::SessionRuntime>,
        tokio::sync::OwnedMutexGuard<()>,
    )>,
    String,
> {
    let Some(id) = existing else {
        return Ok(None);
    };
    state
        .store
        .require_unarchived_session(id)
        .await
        .map_err(|e| e.to_string())?;
    if !matches!(
        state.store.frame_state_scope(id).await.map_err(|e| e.to_string())?,
        Some(wisp_store::StateScope::Mainline { project_id }) if project_id == project
    ) {
        return Err(
            "Session imports can only update mainline conversations in the selected project".into(),
        );
    }
    if state
        .store
        .get_acp_session(id)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
        || state
            .store
            .session_branch_state(id)
            .await
            .map_err(|e| e.to_string())?
            .is_some()
    {
        return Err(
            "Bound ACP sessions and conversation branches cannot be updated by session import"
                .into(),
        );
    }
    if state.running_turns.lock().await.contains(id) || state.reviewing.lock().unwrap().contains(id)
    {
        return Err("Wait for the imported conversation to finish before updating it".into());
    }
    let rt = state.session_runtime(id).await;
    let guard = rt
        .workflow
        .clone()
        .try_lock_owned()
        .map_err(|_| "The imported conversation is busy")?;
    if rt.has_queued_turns() {
        return Err("Remove queued messages before updating this conversation".into());
    }
    Ok(Some((rt, guard)))
}

/// Apply a prepared archive into `project`; WebView and native imports share it.
/// An updated conversation is locked meanwhile and reloads its agent afterwards.
/// The caller holds a project activity guard, so the destination cannot move
/// while its root is resolved here and the archive lands in it.
async fn import_prepared_archive(
    state: &AppState,
    project: &str,
    source: &str,
    prepared: PreparedArchive,
) -> Result<wisp_dto::native_session_import::ImportResult, String> {
    let (_, root) = state
        .store
        .get_project(project)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Target project not found")?;
    let root = PathBuf::from(root);
    if !root.is_absolute() || !root.is_dir() {
        return Err("The target workspace directory is unavailable".into());
    }
    crate::exploration_commands::require_writable_scope(
        &state.store,
        &wisp_store::StateScope::mainline(project),
    )
    .await?;
    let existing = existing_import(&state.store, project, prepared.source_session_id()).await?;
    let locked = lock_import_target(state, project, existing.as_deref()).await?;
    let model = models::active_profile_id(&state.store).await;
    let result =
        apply_prepared_archive(&state.store, project, &root, &model, source, prepared).await?;
    if let Some((rt, _workflow)) = &locked {
        *rt.agent.lock().await = None;
        rt.sync_last_seq_from_store(&state.store, &result.frame_id)
            .await?;
    }
    Ok(result)
}

/// The explicit, regular destination project of a native import request.
pub(crate) async fn native_import_project<'a>(
    state: &AppState,
    request: &'a wisp_dto::native_settings::Request,
) -> Result<&'a str, String> {
    let project = request
        .project_id
        .as_deref()
        .filter(|id| !id.is_empty() && id.trim() == *id)
        .ok_or("An explicit destination project is required")?;
    if wisp_store::is_assistant_project_id(project) {
        return Err("Choose a regular destination project".into());
    }
    state
        .store
        .get_project(project)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Destination project not found")?;
    Ok(project)
}

/// Native archive import uses explicit project identity, without selecting a WebView.
pub(crate) async fn execute_native(
    state: &AppState,
    request: &wisp_dto::native_settings::Request,
) -> Result<serde_json::Value, String> {
    use wisp_dto::native_session_import::{ImportRequest, PreviewRequest};
    let project = native_import_project(state, request).await?;
    match request.command.as_str() {
        "native_session_archive_preview" => {
            let input: PreviewRequest =
                serde_json::from_value(request.args.clone()).map_err(|e| e.to_string())?;
            let prepared = prepare_archive(&input.archive_path).await?;
            serde_json::to_value(
                preview_archive(&state.store, project, &input.archive_path, &prepared).await?,
            )
            .map_err(|e| e.to_string())
        }
        "native_session_archive_import" => {
            let input: ImportRequest =
                serde_json::from_value(request.args.clone()).map_err(|e| e.to_string())?;
            let prepared = prepare_archive(&input.archive_path).await?;
            validate_review(&prepared, &input)?;
            let _project_guard = state.begin_project_exclusive_activity(project)?;
            let result =
                import_prepared_archive(state, project, &input.archive_path, prepared).await?;
            serde_json::to_value(result).map_err(|e| e.to_string())
        }
        _ => Err("Unsupported native session import command".into()),
    }
}

/// Pick a session-export zip and import it into the active project. Returns
/// the import summary, or `None` if the user cancelled the dialog.
#[tauri::command]
pub(super) async fn import_session_archive(
    app: AppHandle,
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
) -> Result<Option<wisp_dto::native_session_import::ImportResult>, String> {
    use tauri_plugin_dialog::DialogExt;

    // The project this window showed when the import began, even if the
    // window switches projects while the picker is open.
    let project = state.require_active(window.label())?.id;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("Wisp session export", &["zip"])
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(picked) = rx.await.map_err(|e| format!("{e}"))? else {
        return Ok(None);
    };
    let source = picked.to_string();
    let prepared = prepare_archive(&source).await?;
    let _project_activity = state.begin_project_activity(&project)?;
    import_prepared_archive(&state, &project, &source, prepared)
        .await
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn shared_session_export_is_readable_by_the_existing_archive_import() {
        let root = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(std::path::Path::new(":memory:"))
            .await
            .unwrap();
        store
            .create_project("p", "Project", root.path().to_str().unwrap())
            .await
            .unwrap();
        store
            .create_frame("s", "p", "OPERON", "fake")
            .await
            .unwrap();
        store
            .append_message("s", 0, &wisp_llm::Message::user("Compatible question"))
            .await
            .unwrap();
        std::fs::write(root.path().join("data.csv"), b"A,B\n1,2\n").unwrap();
        let (export, _) = crate::session_export::prepare_session_export(
            &store,
            root.path(),
            "s",
            vec!["data.csv".into()],
            true,
        )
        .await
        .unwrap()
        .reviewed("saved revision".into())
        .await
        .unwrap();
        let destination = root.path().join("export.zip");
        let (bytes, checksum) =
            crate::session_export::write_session_export(export, destination.clone())
                .await
                .unwrap();
        let archive = prepare_archive(destination.to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(bytes, std::fs::metadata(&destination).unwrap().len());
        assert_eq!(
            checksum,
            wisp_sync::sha256_hex(&std::fs::read(&destination).unwrap())
        );
        let preview = preview_archive(&store, "p", destination.to_str().unwrap(), &archive)
            .await
            .unwrap();
        assert_eq!(preview.source_session_id, "s");
        assert_eq!(preview.messages[0].text, "Compatible question");
        assert_eq!(preview.artifacts, ["data.csv"]);
        assert_eq!(preview.message_count, 1);
        assert_eq!(preview.artifacts.len(), 1);
        let imported_root = tempfile::tempdir().unwrap();
        store
            .create_project("target", "Target", imported_root.path().to_str().unwrap())
            .await
            .unwrap();
        let imported = apply_prepared_archive(
            &store,
            "target",
            imported_root.path(),
            "fake",
            destination.to_str().unwrap(),
            archive,
        )
        .await
        .unwrap();
        assert_eq!(imported.status, "imported");
        assert_eq!(imported.artifact_count, 1);
        assert!(imported.missing_artifacts.is_empty());
        assert_eq!(
            std::fs::read(imported_root.path().join("data.csv")).unwrap(),
            b"A,B\n1,2\n"
        );
        assert_eq!(
            store.load_messages(&imported.frame_id).await.unwrap()[0]
                .content
                .as_text(),
            "Compatible question"
        );
    }
}
