//! Per-conversation composer and panel state read in one `get_session_controls`
//! call when the desktop switches conversations.
//!
//! Each field keeps the meaning of the single-purpose getter it replaces on the
//! switch path (`get_session_model`, `get_session_plan_mode`, ...); those
//! getters remain for the places that refresh one setting after a change.
use serde::{Deserialize, Serialize};

use crate::{AcpSessionState, ScheduleRecord, Specialist, SwarmProgress};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionControls {
    /// Settings the old getters only returned for a conversation of the
    /// window's active project. `None` where those getters returned an error,
    /// so the UI applies the same fallbacks it used for a failed getter.
    #[serde(default)]
    pub scoped: Option<ScopedSessionControls>,
    /// `get_session_specialist`.
    #[serde(default)]
    pub specialist: Option<Specialist>,
    /// `get_auto_review_enabled` with this conversation's id.
    #[serde(default)]
    pub auto_review_enabled: bool,
    /// `get_session_default_execution_context`: the stored value, `"local"`
    /// for an explicit pin to this machine, `None` to follow the global default.
    #[serde(default)]
    pub default_execution_context: Option<String>,
    /// `list_session_execution_context_ids`.
    #[serde(default)]
    pub execution_context_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ScopedSessionControls {
    /// `get_session_model`: a model profile id, or `acp:<agent label>` for a
    /// conversation bound to an ACP agent.
    pub model_id: String,
    /// `get_session_service_tier`.
    #[serde(default)]
    pub service_tier: Option<String>,
    /// `get_session_reasoning_effort` (older builds stored `""` for the
    /// provider default; the UI treats that as `None`).
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// `get_session_subagent_model`: `None` follows the global default,
    /// `Some("")` follows this conversation's model, otherwise a profile id.
    #[serde(default)]
    pub subagent_model: Option<String>,
    /// `get_session_plan_mode`: `None` for an ACP-bound conversation.
    #[serde(default)]
    pub plan_mode: Option<bool>,
    /// `get_session_full_permission`.
    #[serde(default)]
    pub full_permission: bool,
    /// `get_acp_session_agent`.
    #[serde(default)]
    pub acp_agent_id: Option<String>,
    /// `get_acp_session_state`.
    #[serde(default)]
    pub acp_state: Option<AcpSessionState>,
    /// `get_swarm_progress`.
    #[serde(default)]
    pub swarm_progress: Option<SwarmProgress>,
    /// The conversation timer (`replace_previous_turn`) among `list_schedules`.
    #[serde(default)]
    pub conversation_timer: Option<ScheduleRecord>,
}
