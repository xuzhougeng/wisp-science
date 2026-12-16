//! `get_session_controls`: everything the composer and the conversation panels
//! read for one conversation when the desktop switches to it, in one reply.
//!
//! A switch used to send about a dozen single-setting getters. Each is a few
//! small store reads, but every reply is its own IPC round trip and its own
//! reactive update in the WebView, and the replies are delivered on the same
//! main thread that is laying out the hydrated transcript, so they all
//! resolved together after it, at a latency that grew with the conversation.
//! One reply makes that one update. The single getters stay for the places that
//! refresh a single setting after changing it.
use crate::AppState;
use tauri::State;
use wisp_dto::{ScopedSessionControls, SessionControls};
use wisp_store::Store;

#[tauri::command]
pub(crate) async fn get_session_controls(
    state: State<'_, AppState>,
    window: crate::workspace_surface::WorkspaceSurface,
    session_id: String,
) -> Result<SessionControls, String> {
    let active_project_id = state.require_active(window.label())?.id;
    let live = LiveSessionControls {
        full_permission: crate::approval_commands::session_full_permission(&state, &session_id),
        cached_swarm_progress: crate::swarm_progress::cached_progress(&state, &session_id),
    };
    let mut controls =
        read_session_controls(&state.store, &active_project_id, &session_id, live).await?;
    if let Some(scoped) = controls.scoped.as_mut() {
        // The single getter's failure left the mode controls untouched; so
        // does `None` here.
        scoped.acp_state = crate::acp::native_session_state(&state, &session_id)
            .await
            .ok()
            .flatten();
    }
    Ok(controls)
}

/// In-memory session state the store does not hold.
#[derive(Default)]
pub(crate) struct LiveSessionControls {
    pub(crate) full_permission: bool,
    pub(crate) cached_swarm_progress: Option<wisp_dto::SwarmProgress>,
}

/// The store-backed part of `get_session_controls`. `acp_state` is left `None`
/// for the caller, which owns the live ACP runtimes.
pub(crate) async fn read_session_controls(
    store: &Store,
    active_project_id: &str,
    session_id: &str,
    live: LiveSessionControls,
) -> Result<SessionControls, String> {
    let in_active_project = store
        .frame_project_id(session_id)
        .await
        .map_err(|error| error.to_string())?
        .as_deref()
        == Some(active_project_id);
    let scoped = if in_active_project {
        Some(read_scoped(store, active_project_id, session_id, live).await?)
    } else {
        None
    };
    let specialist = match crate::specialists::session_specialist(store, session_id).await {
        Some(specialist) => Some(to_dto(&specialist)?),
        None => None,
    };
    Ok(SessionControls {
        scoped,
        specialist,
        auto_review_enabled: crate::load_auto_review_enabled(store, session_id).await,
        default_execution_context: crate::ssh_hosts::stored_session_default_execution_context(
            store, session_id,
        )
        .await
        .stored_value()
        .map(str::to_string),
        execution_context_ids: store
            .list_session_execution_context_ids(session_id)
            .await
            .map_err(|error| error.to_string())?,
    })
}

async fn read_scoped(
    store: &Store,
    project_id: &str,
    session_id: &str,
    live: LiveSessionControls,
) -> Result<ScopedSessionControls, String> {
    let swarm_progress = match live.cached_swarm_progress {
        Some(progress) => Some(progress),
        // The single getter's failure left the panel untouched; so does `None`.
        None => crate::swarm_progress::saved_progress(store, session_id)
            .await
            .ok()
            .flatten(),
    };
    let conversation_timer = store
        .list_schedules(project_id)
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|schedule| {
            schedule.replace_previous_turn && schedule.frame_id.as_deref() == Some(session_id)
        });
    Ok(ScopedSessionControls {
        model_id: crate::models::session_model_label(store, session_id).await?,
        service_tier: store
            .frame_service_tier(session_id)
            .await
            .map_err(|error| error.to_string())?,
        reasoning_effort: store
            .frame_reasoning_effort(session_id)
            .await
            .map_err(|error| error.to_string())?,
        subagent_model: crate::models::session_subagent_model_override(store, session_id).await?,
        plan_mode: crate::plan_mode::session_plan_mode_toggle(store, session_id).await,
        full_permission: live.full_permission,
        acp_agent_id: crate::acp::session_agent_id(store, session_id).await?,
        acp_state: None,
        swarm_progress,
        conversation_timer,
    })
}

/// A backend record whose `wisp-dto` mirror has the same serde shape.
fn to_dto<T: serde::Serialize, U: serde::de::DeserializeOwned>(value: &T) -> Result<U, String> {
    serde_json::from_value(serde_json::to_value(value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> Store {
        let store = Store::open(std::path::Path::new(":memory:")).await.unwrap();
        store.create_project("a", "A", "").await.unwrap();
        store.create_project("b", "B", "").await.unwrap();
        store
            .create_frame("s", "a", "OPERON", "model")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_conversation_of_another_project_gets_only_the_unscoped_settings() {
        let store = store().await;
        store
            .upsert_execution_context(&wisp_store::ExecutionContext::new("ssh:gpu", "GPU").unwrap())
            .await
            .unwrap();
        store
            .set_session_execution_context_enabled("s", "ssh:gpu", true)
            .await
            .unwrap();
        crate::save_auto_review_enabled(&store, "s", true)
            .await
            .unwrap();

        let controls = read_session_controls(&store, "b", "s", LiveSessionControls::default())
            .await
            .unwrap();

        // The single getters for these settings refused a conversation of
        // another project; the UI's fallbacks for that are what `None` gets.
        assert_eq!(controls.scoped, None);
        assert!(controls.auto_review_enabled);
        assert_eq!(controls.execution_context_ids, vec!["ssh:gpu".to_string()]);
    }

    #[tokio::test]
    async fn a_conversation_of_the_active_project_reports_each_setting() {
        let store = store().await;
        store
            .set_frame_service_tier("s", "a", Some("flex"))
            .await
            .unwrap();
        store
            .set_frame_reasoning_effort("s", "a", Some("high"))
            .await
            .unwrap();
        store
            .set_frame_subagent_model("s", "a", Some(""))
            .await
            .unwrap();
        // `plan_mode::setting_key`.
        store
            .set_setting("frame_plan_mode:s", "true")
            .await
            .unwrap();
        let specialist = crate::specialists::ensure(&store).await.remove(0);
        crate::specialists::set_frame_specialist(&store, "s", &specialist.id)
            .await
            .unwrap();
        store
            .create_schedule(&wisp_store::ScheduleRecord {
                id: "timer".into(),
                project_id: "a".into(),
                frame_id: Some("s".into()),
                replace_previous_turn: true,
                name: "Every hour".into(),
                prompt: "check".into(),
                interval_secs: 3600,
                enabled: true,
                ..Default::default()
            })
            .await
            .unwrap();

        let controls = read_session_controls(
            &store,
            "a",
            "s",
            LiveSessionControls {
                full_permission: true,
                cached_swarm_progress: None,
            },
        )
        .await
        .unwrap();

        let scoped = controls.scoped.expect("the conversation is in project a");
        assert_eq!(
            scoped.model_id,
            crate::models::session_profile_id(&store, "s").await
        );
        assert_eq!(scoped.service_tier.as_deref(), Some("flex"));
        assert_eq!(scoped.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(scoped.subagent_model.as_deref(), Some(""));
        assert_eq!(scoped.plan_mode, Some(true));
        assert!(scoped.full_permission);
        assert_eq!(scoped.acp_agent_id, None);
        assert_eq!(scoped.swarm_progress, None);
        assert_eq!(
            scoped.conversation_timer.map(|timer| timer.id).as_deref(),
            Some("timer")
        );
        assert_eq!(
            controls.specialist.map(|s| s.id),
            Some(specialist.id.clone())
        );
        assert_eq!(controls.default_execution_context, None);
    }

    #[tokio::test]
    async fn an_acp_bound_conversation_has_no_local_plan_mode_and_an_acp_model_label() {
        let store = store().await;
        store
            .save_acp_session(&wisp_store::AcpSessionBinding {
                frame_id: "s".into(),
                agent_profile_id: "agent-1".into(),
                profile_fingerprint: "fp".into(),
                agent_session_id: "remote".into(),
                cwd: "".into(),
                protocol_version: 1,
                agent_info_json: "{}".into(),
                capabilities_json: "{}".into(),
                created_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();

        let scoped = read_session_controls(&store, "a", "s", LiveSessionControls::default())
            .await
            .unwrap()
            .scoped
            .unwrap();

        assert_eq!(scoped.plan_mode, None);
        assert_eq!(scoped.acp_agent_id.as_deref(), Some("agent-1"));
        assert!(scoped.model_id.starts_with("acp:"), "{}", scoped.model_id);
    }

    #[tokio::test]
    async fn the_reply_deserializes_into_the_ui_dto() {
        let store = store().await;
        let controls = read_session_controls(&store, "a", "s", LiveSessionControls::default())
            .await
            .unwrap();
        let wire = serde_json::to_value(&controls).unwrap();
        let back: SessionControls = serde_json::from_value(wire).unwrap();
        assert_eq!(back, controls);
    }
}
