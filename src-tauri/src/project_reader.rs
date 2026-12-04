use std::sync::{atomic::AtomicBool, Arc};
use wisp_app::project_reader::{
    read_sessions, resolve_reference_sessions, retry_with_setup, ReaderSetup, READER_OUTPUT_TOKENS,
};
pub use wisp_app::project_reader::{RetryTarget, READER_RUBRIC};
use wisp_core::swarm::SwarmReporter;
use wisp_llm::Provider;
use wisp_store::Store;
/// Resolve `#project` and explicit `#session` scopes into one compact runtime
/// injection. Project ids are deliberately supplied separately from ordinary
/// composer references so artifacts, skills, and compute keep their existing
/// path.
#[cfg(test)]
pub async fn read_references(
    store: &Store,
    project_ids: &[String],
    explicit_session_ids: &[String],
    target_frame_id: &str,
    question: &str,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    read_references_with_progress(
        store,
        project_ids,
        explicit_session_ids,
        target_frame_id,
        question,
        cancel,
        None,
    )
    .await
}

pub async fn read_references_with_progress(
    store: &Store,
    project_ids: &[String],
    explicit_session_ids: &[String],
    target_frame_id: &str,
    question: &str,
    cancel: &AtomicBool,
    progress: Option<&SwarmReporter<'_>>,
) -> Result<Option<String>, String> {
    if project_ids.is_empty() && explicit_session_ids.is_empty() {
        return Ok(None);
    }
    let sessions =
        resolve_reference_sessions(store, project_ids, explicit_session_ids, target_frame_id)
            .await?;

    read_sessions(
        store,
        sessions,
        prepare_reader(store, target_frame_id, question),
        cancel,
        progress,
    )
    .await
}

async fn prepare_reader(
    store: &Store,
    target_frame_id: &str,
    question: &str,
) -> Result<ReaderSetup, String> {
    let reader = crate::specialists::get(store, "reader")
        .await
        .unwrap_or_else(crate::specialists::builtin_reader);
    let context_window = crate::specialists::specialist_context_window(store, &reader).await;
    let (
        provider,
        api_url,
        model,
        api_key,
        profile_max_tokens,
        _reasoning_effort,
        service_tier,
        user_agent,
        send_user_agent,
        send_session_id,
        session_header_name,
    ) = crate::specialists::specialist_llm(store, &reader).await;
    let cfg = reader_provider_config(
        &provider,
        &api_url,
        &api_key,
        &model,
        READER_OUTPUT_TOKENS,
        &service_tier,
        &user_agent,
        send_user_agent,
        send_session_id,
        &session_header_name,
        target_frame_id,
    )
    .map_err(|error| format!("Reader model is unavailable: {error}"))?;
    let llm: Arc<dyn Provider> = Arc::from(wisp_llm::build(cfg));
    // A reasoning model can still burn the compact Reader budget if the
    // provider ignores the thinking-off toggle (#784). Keep the profile's
    // full budget on hand for the single output/format retry. If there is no
    // larger budget, retry the same provider with a shorter-output rubric.
    let retry_llm: Option<Arc<dyn Provider>> = if profile_max_tokens > READER_OUTPUT_TOKENS {
        reader_provider_config(
            &provider,
            &api_url,
            &api_key,
            &model,
            profile_max_tokens,
            &service_tier,
            &user_agent,
            send_user_agent,
            send_session_id,
            &session_header_name,
            target_frame_id,
        )
        .ok()
        .map(|cfg| Arc::from(wisp_llm::build(cfg)))
    } else {
        None
    };
    ReaderSetup::new(llm, retry_llm, model, context_window, question)
}

/// Re-run the failed chunks of a finished Reader batch. `progress` must be a
/// reporter resumed from that batch's snapshot so the same card continues.
/// Returns a runtime injection with the recovered evidence; the caller decides
/// which later turn receives it. Phase is set here on success only.
pub async fn retry_failed_sessions(
    store: &Store,
    targets: &[RetryTarget],
    target_frame_id: &str,
    question: &str,
    cancel: &AtomicBool,
    progress: &SwarmReporter<'_>,
) -> Result<String, String> {
    let setup = prepare_reader(store, target_frame_id, question).await?;
    retry_with_setup(store, &setup, targets, cancel, progress).await
}

/// Retrieval is a JSON extraction job, not a reasoning job. Do not inherit the
/// bound profile's effort: DeepSeek V4 thinks at `high` by default and that
/// CoT eats the 2048-token Reader cap before any JSON is written (#1019, #1084).
fn reader_provider_config(
    provider: &str,
    api_url: &str,
    api_key: &str,
    model: &str,
    max_tokens: u64,
    service_tier: &str,
    user_agent: &str,
    send_user_agent: bool,
    send_session_id: Option<bool>,
    session_header_name: &str,
    session_id: &str,
) -> Result<wisp_llm::ProviderConfig, String> {
    let mut cfg = crate::build_provider_config(
        provider,
        api_url,
        api_key,
        model,
        max_tokens,
        "",
        service_tier,
        user_agent,
        send_user_agent,
        send_session_id,
        session_header_name,
        Some(session_id),
    )?;
    cfg.thinking_enabled = Some(false);
    Ok(cfg)
}
