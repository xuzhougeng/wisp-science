//! Shared frozen-history evidence retrieval for the legacy desktop.
pub(crate) use wisp_app::side_evidence::{
    answer_prompt, classify_intent, history_from_events, history_from_messages, retrieve_evidence,
    run_evidence, run_server_evidence, SessionFallback, SideChatIntent, SideChatResponse,
    SYSTEM_PROMPT,
};
