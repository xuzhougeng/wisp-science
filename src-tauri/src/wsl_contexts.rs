use tauri::State;
use wisp_runs::wsl_contexts::{list_wsl_distros, persist_wsl_contexts};

#[tauri::command]
pub async fn import_wsl_contexts(
    state: State<'_, crate::AppState>,
) -> Result<Vec<wisp_store::ExecutionContext>, String> {
    let distros = list_wsl_distros().await?;
    persist_wsl_contexts(&state.store, &distros).await
}
