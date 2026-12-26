use super::context_epochs::{HEAD_EPOCH_ROWS, LIVE_LOG_ROWS};
use super::{
    parse_role, session_display_title, MessageResourceLink, RecentSessionDetail,
    SessionSearchOptions, SessionSearchResult, Store,
};
use anyhow::Result;
use chrono::{Datelike, Duration, Local};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, Transaction};
use std::collections::{HashMap, HashSet};
use wisp_llm::Message;

/// Whether a branch state from [`Store::session_branch_state`] or
/// [`Store::list_session_branch_states`] is frozen as read-only history:
/// `merged` (brought back into its source) or `orphaned` (its source lost
/// the turn it split from). An `active` branch and a conversation that is
/// no branch (`None`) take new messages.
pub fn branch_state_is_frozen(state: Option<&str>) -> bool {
    matches!(state, Some("merged" | "orphaned"))
}

/// What a host answers when something tries to start or add to a turn in
/// a frozen branch: the WebView desktop's wording, shared so both hosts say
/// the same.
pub const FROZEN_BRANCH_REFUSAL: &str =
    "This conversation branch is frozen and cannot accept new messages.";

/// What a host answers when a frozen branch is to be handed off, reviewed
/// or moved to another project: the Tauri desktop's wording for its native
/// clients, shared so both hosts say the same.
pub const FROZEN_BRANCH_CHANGE_REFUSAL: &str = "Frozen conversation branches cannot be changed";

/// What a host answers when a branch, frozen or not, is to be branched
/// again: the WebView desktop's wording, shared so both hosts say the same.
pub const BRANCH_AGAIN_REFUSAL: &str = "Conversation branches cannot be branched again.";

/// Synthetic model-context checkpoints are not user-authored questions.
/// Keep both markers for archives written before semantic compaction existed.
pub fn is_compaction_checkpoint(text: &str) -> bool {
    text.starts_with("[context summary checkpoint]") || text.starts_with("[compacted;")
}

/// Sidebar, project-card count, and search (#888): a root frame is visible
/// once it has a user turn **or** an explicit title. Unconfigured empty drafts stay
/// hidden. Keep this in lockstep with every list/count/search query that
/// should match `list_sessions_page`.
const SESSION_IS_LISTABLE_SQL: &str = "(\
EXISTS (SELECT 1 FROM messages mm WHERE mm.frame_id = f.id AND mm.role = 'user') \
OR TRIM(COALESCE(f.title, '')) <> '')";

impl Store {
    /// Older read-only project databases have no visibility preference yet.
    async fn session_shelved_sql(&self, shelved: Option<bool>) -> Result<String> {
        Ok(match shelved {
            None => "1".into(),
            Some(value) if Self::has_column(&self.pool, "frames", "shelved").await? => {
                format!("COALESCE(f.shelved, 0) = {}", i32::from(value))
            }
            Some(true) => "0".into(),
            Some(false) => "1".into(),
        })
    }

    pub async fn session_is_shelved(&self, frame_id: &str) -> Result<bool> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.session_is_shelved(frame_id)).await;
        }
        let filter = self.session_shelved_sql(Some(true)).await?;
        Ok(sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM frames f WHERE f.id=? AND {filter})"
        ))
        .bind(frame_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// A display preference, independent of notebook sealing. Preserve activity,
    /// folder, pin, messages and research archive state when shelving/restoring.
    pub async fn set_session_shelved(
        &self,
        frame_id: &str,
        project_id: &str,
        shelved: bool,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.set_session_shelved(frame_id, project_id, shelved)).await;
        }
        let result = sqlx::query("UPDATE frames SET shelved=? WHERE id=? AND project_id=? AND parent_frame_id=id AND exploration_id IS NULL")
            .bind(shelved).bind(frame_id).bind(project_id).execute(&self.pool).await?;
        if result.rows_affected() == 0 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    /// Pending ACP choices are durable drafts. Older read-only databases keep
    /// the original visibility rule without creating or migrating anything.
    pub(crate) async fn session_listable_sql(&self) -> Result<String> {
        Ok(
            if Self::has_column(&self.pool, "frames", "acp_agent_selection").await? {
                format!("({SESSION_IS_LISTABLE_SQL} OR NULLIF(TRIM(f.acp_agent_selection),'') IS NOT NULL OR EXISTS(SELECT 1 FROM acp_sessions a WHERE a.frame_id=f.id))")
            } else {
                SESSION_IS_LISTABLE_SQL.to_owned()
            },
        )
    }
}

/// Recent, last-role, and resume: a conversation that has actually been used.
/// A named unused draft is listable but has nothing to rank or reopen.
pub(crate) const SESSION_HAS_USER_TURN_SQL: &str =
    "EXISTS (SELECT 1 FROM messages mm WHERE mm.frame_id = f.id AND mm.role = 'user')";

/// Token totals for one root session, folded from the persisted per-round
/// `Usage` transcript events (the `frames` token columns are never updated).
#[derive(serde::Serialize)]
pub struct SessionTokenUsage {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cached: i64,
}

/// Token totals for one project workspace. Only sessions with persisted usage
/// events contribute to the totals and count.
#[derive(serde::Serialize)]
pub struct ProjectTokenUsage {
    pub project_id: String,
    pub name: String,
    pub workspace_dir: String,
    pub updated_at: i64,
    pub session_count: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cached: i64,
}

#[derive(serde::Serialize)]
pub struct SessionTokenUsagePage {
    pub items: Vec<SessionTokenUsage>,
    pub total: i64,
}

#[derive(serde::Serialize)]
pub struct TokenUsageDay {
    pub date: String,
    pub tokens: i64,
    pub future: bool,
}

#[derive(serde::Serialize)]
pub struct ModelTokenUsage {
    pub model: String,
    pub tokens: i64,
}

/// One ranked SKILL or MCP tool from persisted `ToolCall` transcript events.
#[derive(serde::Serialize)]
pub struct ToolCallUsage {
    /// `"skill"` for `use_skill`, `"mcp"` for `mcp:*` tools.
    pub kind: String,
    pub name: String,
    pub calls: i64,
}

/// Where an incremental reader stopped in a frame's head-epoch log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageLogCursor {
    pub epoch: i64,
    pub seq: i64,
    pub id: String,
    /// Head-epoch rows at or below `seq`, readable or not.
    pub rows: i64,
}

/// What [`Store::load_messages_since`] read.
#[derive(Debug, Default)]
pub struct MessageLogDelta {
    /// The cursor no longer described the log, so `messages` is the whole
    /// head epoch rather than a suffix to append.
    pub reset: bool,
    pub messages: Vec<Message>,
    /// `None` only while the head epoch has no readable row.
    pub cursor: Option<MessageLogCursor>,
}

/// How much one transcript page may carry besides its turn count. A few
/// agentic turns can hold thousands of visual events, so a turn limit alone
/// does not bound what a page costs to read, encode and render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptPageBudget {
    /// Visual events the page may span, counted by event sequence distance.
    pub max_events: usize,
    /// Live-log messages the page may span.
    pub max_messages: usize,
}

impl TranscriptPageBudget {
    /// Exactly `turn_limit` turns, whatever they weigh.
    pub const UNBOUNDED: Self = Self {
        max_events: usize::MAX,
        max_messages: usize::MAX,
    };
}

/// The event-log reads a conversation load makes by kind. Each names its kind
/// as a literal, written exactly as in `0072_session_event_kind_indexes.sql`:
/// that is what lets SQLite use the partial index instead of walking every
/// event of the conversation.
pub(crate) const TURN_USERS_SQL: &str =
    "SELECT seq,created_at,json_extract(event_json,'$.text') AS text \
     FROM session_ui_events WHERE frame_id=? \
     AND json_extract(event_json,'$.kind')='User' ORDER BY seq";
pub(crate) const TURN_REPLIES_SQL: &str =
    "SELECT seq,created_at FROM session_ui_events WHERE frame_id=? \
     AND json_extract(event_json,'$.kind')='Text' ORDER BY seq";
pub(crate) const TURN_BOUNDARIES_SQL: &str =
    "SELECT seq,CAST(json_extract(event_json,'$.seq') AS INTEGER) \
     FROM session_ui_events WHERE frame_id=? \
     AND json_extract(event_json,'$.kind')='MessageBoundary' ORDER BY seq";
pub(crate) const LATEST_PRESENTATION_SQL: &str =
    "SELECT event_json FROM session_ui_events WHERE frame_id=? \
     AND json_extract(event_json,'$.kind')='ToolPresentation' \
     AND json_extract(event_json,'$.presentation_kind')=? ORDER BY seq DESC LIMIT 1";
pub(crate) const UNDONE_EPOCHS_SQL: &str =
    "SELECT json_extract(event_json,'$.epoch') FROM session_ui_events \
     WHERE frame_id=? AND json_extract(event_json,'$.kind')='CompactionUndone' \
     ORDER BY seq";

/// One of the visual events that shape a conversation's turns.
pub(crate) enum TurnEvent {
    /// A user message; `text` is absent on a malformed row.
    User {
        created_at: Option<i64>,
        text: Option<String>,
    },
    /// Reply text was shown at `created_at`.
    Text { created_at: Option<i64> },
    /// The saved message `message_seq` ended here.
    Boundary { message_seq: Option<i64> },
}

/// One pass over a frame's turn-shaping visual events: the outline and where
/// each saved message boundary sits in the event log.
struct SessionEventIndex {
    outline: Vec<(Option<i64>, wisp_dto::SessionOutlineItem)>,
    /// `(event seq, message seq)` of every `MessageBoundary`, in event order.
    boundaries: Vec<(i64, i64)>,
    /// Reading every saved question and reply for the legacy part of the outline.
    outline_messages_ms: u64,
    /// Scanning the conversation's whole event log for turns and boundaries.
    outline_events_ms: u64,
}

impl SessionEventIndex {
    /// Event seq of the newest boundary whose message precedes `message_seq`,
    /// or 0 when the events before it were never recorded.
    fn boundary_before(&self, message_seq: i64) -> i64 {
        self.boundaries
            .iter()
            .filter(|(_, seq)| *seq < message_seq)
            .map(|(event_seq, _)| *event_seq)
            .max()
            .unwrap_or(0)
    }
}

/// Where one transcript page read spent its time, in milliseconds. The two
/// `outline_*` parts read the whole conversation whatever the page size; the
/// rest reads the page. Logged by the desktop to tell a slow open apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TranscriptPageTimings {
    /// Finding the page's turns, including the budget check.
    pub turns_ms: u64,
    /// Every saved question and reply, for the outline's legacy prefix.
    pub outline_messages_ms: u64,
    /// The whole event log, for the outline and message boundaries.
    pub outline_events_ms: u64,
    /// The page's messages, read and decoded.
    pub messages_ms: u64,
    /// The page's visual events, with the output replay cap applied.
    pub events_ms: u64,
    /// Reviews, resource links, branch merges and the latest sequence.
    pub extras_ms: u64,
}

/// Milliseconds since `started`, then restart it: one lap of a page read.
fn lap_ms(started: &mut std::time::Instant) -> u64 {
    let elapsed = started.elapsed().as_millis() as u64;
    *started = std::time::Instant::now();
    elapsed
}

/// One bounded, turn-aligned slice of a saved conversation.
pub struct SessionTranscriptPage {
    pub messages: Vec<(i64, Message)>,
    pub branch_merges: Vec<SessionBranchMergeCard>,
    pub reviews: Vec<(i64, String)>,
    pub ui_events: Vec<String>,
    pub resources: Vec<MessageResourceLink>,
    pub next_before_seq: Option<i64>,
    pub user_offset: usize,
    pub latest_seq: i64,
    /// Message-only legacy prefix preceding visual events. None is the old
    /// message fallback; Some(0) prevents compacted context leaking into UI.
    pub event_message_prefix_len: Option<usize>,
    pub timings: TranscriptPageTimings,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SessionBranchMergeCard {
    pub summary_message_seq: i64,
    pub branch_session_id: String,
    pub branch_title: String,
    pub checkpoint_user_index: usize,
    pub checkpoint_kind: String,
    pub summary: String,
}

/// One immutable read boundary over the append-only visual transcript.
///
/// `through_event_seq` is the newest completed message boundary visible when
/// the snapshot was taken. Readers must not load events beyond it: the main
/// conversation may keep streaming while a secondary read-only answer runs.
pub struct SessionUiEventSnapshot {
    pub through_event_seq: i64,
    pub events: Vec<(i64, String)>,
}

/// One persisted visual-transcript event with its wall-clock stamp.
/// `created_at` is unix epoch milliseconds; `None` for rows written before
/// the column existed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionUiEventRecord {
    pub seq: i64,
    pub created_at: Option<i64>,
    pub event_json: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SessionBranchDeltaMessage {
    pub seq: i64,
    pub role: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SessionBranchLink {
    pub id: String,
    pub title: String,
    pub source_session_id: String,
    pub checkpoint_user_index: usize,
    pub checkpoint_kind: String,
    pub merged: bool,
    pub merge_summary: Option<String>,
}

/// A live branch or subagent conversation nested under another conversation,
/// directly or through intermediate branches and subagents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDescendant {
    pub id: String,
    /// Started by its parent's agent (#1061) rather than branched by the user.
    pub subagent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SessionBranchMergePreview {
    pub main_session_id: String,
    pub branch_session_id: String,
    pub branch_title: String,
    pub checkpoint_user_index: usize,
    pub checkpoint_kind: String,
    pub guard_hash: String,
    pub new_message_count: usize,
    pub messages: Vec<SessionBranchDeltaMessage>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SessionBranchMerge {
    pub main_session_id: String,
    pub branch_session_id: String,
    pub summary_message_seq: i64,
}

#[derive(Clone, serde::Serialize)]
struct BranchMessageRow {
    seq: i64,
    role: String,
    content: Option<String>,
    tool_calls: Option<String>,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
    reasoning: Option<String>,
    ts: i64,
    model_name: Option<String>,
}

const BRANCH_DELTA_MESSAGE_CHARS: usize = 4_000;
const BRANCH_DELTA_MESSAGES: usize = 40;

async fn branch_message_rows(
    tx: &mut Transaction<'_, Sqlite>,
    frame_id: &str,
) -> Result<Vec<BranchMessageRow>> {
    let rows = sqlx::query(&format!(
        "SELECT seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name \
         FROM messages m WHERE m.frame_id=? AND {LIVE_LOG_ROWS} ORDER BY seq"
    ))
    .bind(frame_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(BranchMessageRow {
                seq: row.try_get("seq")?,
                role: row.try_get("role")?,
                content: row.try_get("content")?,
                tool_calls: row.try_get("tool_calls")?,
                tool_call_id: row.try_get("tool_call_id")?,
                tool_name: row.try_get("tool_name")?,
                reasoning: row.try_get("reasoning")?,
                ts: row.try_get("ts")?,
                model_name: row.try_get("model_name")?,
            })
        })
        .collect()
}

fn clipped_branch_text(text: &str) -> String {
    let mut chars = text.chars();
    let clipped = chars
        .by_ref()
        .take(BRANCH_DELTA_MESSAGE_CHARS)
        .collect::<String>();
    if chars.next().is_some() {
        format!("{clipped}\n[… truncated …]")
    } else {
        clipped
    }
}

fn branch_delta_message(row: &BranchMessageRow) -> SessionBranchDeltaMessage {
    let mut text = row
        .content
        .as_deref()
        .and_then(|content| serde_json::from_str::<wisp_llm::Content>(content).ok())
        .map(|content| content.as_text())
        .unwrap_or_default();
    if text.trim().is_empty() {
        text = row
            .tool_name
            .as_deref()
            .map(|name| format!("[tool: {name}]"))
            .or_else(|| row.tool_calls.as_ref().map(|_| "[tool call]".into()))
            .unwrap_or_else(|| "[empty message]".into());
    }
    SessionBranchDeltaMessage {
        seq: row.seq,
        role: if row.role == "internal" {
            "system".into()
        } else {
            row.role.clone()
        },
        text: clipped_branch_text(text.trim()),
    }
}

fn branch_delta_messages(rows: &[BranchMessageRow]) -> Vec<SessionBranchDeltaMessage> {
    if rows.len() <= BRANCH_DELTA_MESSAGES {
        return rows.iter().map(branch_delta_message).collect();
    }
    let half = BRANCH_DELTA_MESSAGES / 2;
    let omitted = rows.len() - BRANCH_DELTA_MESSAGES;
    let mut messages = rows[..half]
        .iter()
        .map(branch_delta_message)
        .collect::<Vec<_>>();
    messages.push(SessionBranchDeltaMessage {
        seq: 0,
        role: "system".into(),
        text: format!("[… {omitted} messages omitted from summary preview …]"),
    });
    messages.extend(rows[rows.len() - half..].iter().map(branch_delta_message));
    messages
}

async fn session_branch_merge_snapshot(
    tx: &mut Transaction<'_, Sqlite>,
    branch_session_id: &str,
    project_id: &str,
) -> Result<(SessionBranchMergePreview, Vec<BranchMessageRow>)> {
    let row = sqlx::query(
        "SELECT f.branched_from,f.branch_point_user_index,f.branch_point_kind,f.title, \
         (SELECT content FROM messages m WHERE m.frame_id=f.id AND m.role='user' \
          ORDER BY m.seq LIMIT 1) AS first_user \
         FROM frames f WHERE f.id=? AND f.project_id=? AND f.parent_frame_id=f.id \
           AND f.exploration_id IS NULL AND f.branched_from IS NOT NULL \
           AND f.branch_point_user_index IS NOT NULL \
           AND f.branch_point_kind IN ('before_user','after_response') \
           AND NOT EXISTS(SELECT 1 FROM session_branch_merges merge WHERE merge.branch_frame_id=f.id)",
    )
    .bind(branch_session_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| anyhow::anyhow!("Conversation is not a mergeable branch"))?;
    let main_session_id: String = row.try_get("branched_from")?;
    let checkpoint_user_index = usize::try_from(row.try_get::<i64, _>("branch_point_user_index")?)?;
    let checkpoint_kind: String = row.try_get("branch_point_kind")?;
    let title = session_display_title(row.try_get("title")?, row.try_get("first_user")?);
    let messages = branch_message_rows(tx, branch_session_id).await?;
    let user_positions = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == "user" && message.tool_name.is_none())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let delta_start = match checkpoint_kind.as_str() {
        "before_user" => user_positions
            .get(checkpoint_user_index)
            .copied()
            .unwrap_or(messages.len()),
        "after_response" => user_positions
            .get(checkpoint_user_index.saturating_add(1))
            .copied()
            .unwrap_or(messages.len()),
        _ => unreachable!(),
    };
    let delta = messages[delta_start..].to_vec();
    let guard_hash = hex::encode(Sha256::digest(serde_json::to_vec(&(
        branch_session_id,
        checkpoint_user_index,
        &checkpoint_kind,
        &delta,
    ))?));
    Ok((
        SessionBranchMergePreview {
            main_session_id,
            branch_session_id: branch_session_id.to_string(),
            branch_title: title.strip_prefix("Branch: ").unwrap_or(&title).to_string(),
            checkpoint_user_index,
            checkpoint_kind,
            guard_hash,
            new_message_count: delta.len(),
            messages: branch_delta_messages(&delta),
        },
        delta,
    ))
}

/// Maximum stdout characters returned for one tool activity group when a
/// transcript page is replayed. The Tauri/UI layer applies its byte ceiling as
/// a second guard; this database-side cap prevents legacy event logs from
/// being materialized in full before that guard can run.
pub(crate) const SESSION_UI_STDOUT_REPLAY_MAX_CHARS: usize = 64 * 1024;
const RECENT_TURN_PREVIEW_MAX_CHARS: usize = 20_000;
pub(crate) const RECENT_TURN_TOOL_PREVIEW_MAX_CHARS: usize = 4_000;

/// Branches and subagents are conversations of their own. Without their
/// parent they stand alone: a subagent nobody can instruct any more becomes
/// writable, and a branch loses its merge target. Exploration frames keep
/// their lineage; their round owns them.
async fn detach_child_rows(tx: &mut Transaction<'_, Sqlite>, frame_id: &str) -> Result<()> {
    sqlx::query("UPDATE frames SET dispatched_from=NULL WHERE dispatched_from=? AND id<>?")
        .bind(frame_id)
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE frames SET branched_from=NULL,branch_point_user_index=NULL,\
         branch_point_kind=NULL WHERE branched_from=? AND id<>? AND exploration_id IS NULL",
    )
    .bind(frame_id)
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Delete every database row owned by a conversation. The cascade is explicit
/// because legacy tables were created without `ON DELETE CASCADE`; sqlx enables
/// `foreign_keys` on every connection, which covers the tables that declare it.
/// Runs are project-level records and survive, but their stale frame reference
/// is cleared. Artifact files are also left untouched in the workspace.
async fn delete_session_rows(
    tx: &mut Transaction<'_, Sqlite>,
    frame_id: &str,
    artifacts: Option<&super::session_artifacts::ArtifactPlan>,
) -> Result<()> {
    if let Some(plan) = artifacts {
        // Other processes can write the project database despite the desktop's
        // activity guard. Check versions again under SQLite's writer lock.
        plan.validate_records(tx, frame_id).await?;
    }
    let co_deleted = artifacts.map_or(&[][..], |plan| &plan.co_deleted);
    let mut ids = super::session_artifacts::disposable_ids(tx, frame_id, co_deleted).await?;
    if let Some(plan) = artifacts {
        let planned = plan.ids();
        if planned.iter().any(|id| !ids.contains(id)) {
            anyhow::bail!("Session artifacts changed. Review a fresh preview before continuing.");
        }
        ids.retain(|id| planned.contains(id));
    }
    let artifact_ids = serde_json::to_string(&ids)?;
    sqlx::query("DELETE FROM research_archive_continuations WHERE frame_id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM research_archives WHERE frame_id=? AND frozen_at IS NULL")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE runs SET frame_id=NULL \
         WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    )
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "DELETE FROM message_resource_links \
         WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    )
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM turn_file_undo \
         WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    )
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;

    for statement in [
        "DELETE FROM research_edges WHERE source_id IN (SELECT id FROM research_nodes WHERE kind='artifact' AND ref_id IN (SELECT value FROM json_each(?1))) OR target_id IN (SELECT id FROM research_nodes WHERE kind='artifact' AND ref_id IN (SELECT value FROM json_each(?1)))",
        "DELETE FROM research_nodes WHERE kind='artifact' AND ref_id IN (SELECT value FROM json_each(?1))",
        "DELETE FROM artifact_dependencies WHERE artifact_version_id IN (SELECT id FROM artifact_versions WHERE artifact_id IN (SELECT value FROM json_each(?1))) OR depends_on_version_id IN (SELECT id FROM artifact_versions WHERE artifact_id IN (SELECT value FROM json_each(?1)))",
        "DELETE FROM artifact_heads WHERE artifact_id IN (SELECT value FROM json_each(?1))",
        "DELETE FROM artifact_versions WHERE artifact_id IN (SELECT value FROM json_each(?1))",
        "DELETE FROM artifacts WHERE id IN (SELECT value FROM json_each(?1))",
    ] {
        sqlx::query(statement).bind(&artifact_ids).execute(&mut **tx).await?;
    }

    sqlx::query(
        "UPDATE global_memories SET source_frame_id=NULL \
         WHERE source_frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    )
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM schedule_runs WHERE schedule_id IN (SELECT id FROM schedules WHERE replace_previous_turn=1 AND frame_id IN (SELECT id FROM frames WHERE root_frame_id=?))")
        .bind(frame_id).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM schedules WHERE replace_previous_turn=1 AND frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)")
        .bind(frame_id).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM session_timer_turns WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)")
        .bind(frame_id).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE schedules SET frame_id=NULL \
         WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    )
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE schedule_runs SET frame_id=NULL \
         WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    )
    .bind(frame_id)
    .execute(&mut **tx)
    .await?;

    for statement in [
        "DELETE FROM agent_workflow_deliveries WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM session_branch_merges WHERE EXISTS (SELECT 1 FROM frames frame WHERE frame.root_frame_id=? AND (frame.id=session_branch_merges.source_frame_id OR frame.id=session_branch_merges.branch_frame_id))",
        "DELETE FROM ask_user_requests WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM session_imports WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM codex_imports WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM session_execution_contexts WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM session_reviews WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM session_ui_events WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM proposed_plans WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM codex_turn_configs WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM acp_sessions WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM execution_log WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM context_epochs WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
        "DELETE FROM messages WHERE frame_id IN (SELECT id FROM frames WHERE root_frame_id=?)",
    ] {
        sqlx::query(statement)
            .bind(frame_id)
            .execute(&mut **tx)
            .await?;
    }
    detach_child_rows(tx, frame_id).await?;
    // An Artifact promoted into Run lineage is project evidence, no longer
    // disposable Session state. Keep its root frame as an invisible ownership
    // tombstone because the legacy Artifact schema requires a frame FK. Session
    // pickers only show roots with a user message, all of which were removed.
    sqlx::query("DELETE FROM frames WHERE root_frame_id=? AND id<>?")
        .bind(frame_id)
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    let retained: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artifacts WHERE root_frame_id=?)")
            .bind(frame_id)
            .fetch_one(&mut **tx)
            .await?;
    if retained {
        sqlx::query(
            "UPDATE frames SET status='deleted',folder_id=NULL,branched_from=NULL,pinned=0,\
             title=NULL WHERE id=?",
        )
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM frames WHERE id=?")
            .bind(frame_id)
            .execute(&mut **tx)
            .await?;
    }
    if let Some(plan) = artifacts {
        plan.source_commit_receipt(tx, frame_id).await?;
    }
    Ok(())
}

impl Store {
    pub async fn session_has_conversation_branches(
        &self,
        frame_id: &str,
        project_id: &str,
    ) -> Result<bool> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.session_has_conversation_branches(frame_id, project_id)).await;
        }
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM frames WHERE project_id=? AND parent_frame_id=id \
             AND exploration_id IS NULL AND branched_from=?)",
        )
        .bind(project_id)
        .bind(frame_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Every live branch and subagent under a conversation, deepest first so
    /// each can be deleted before the conversation it hangs from.
    pub async fn list_session_descendants(
        &self,
        frame_id: &str,
        project_id: &str,
    ) -> Result<Vec<SessionDescendant>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_session_descendants(frame_id, project_id)).await;
        }
        // The depth cap terminates malformed cyclic links.
        let rows: Vec<(String, bool)> = sqlx::query_as(
            "WITH RECURSIVE family(id, depth) AS ( \
                SELECT id, 0 FROM frames WHERE id=? AND project_id=? AND parent_frame_id=id \
                UNION \
                SELECT f.id, family.depth + 1 FROM frames f JOIN family \
                    ON f.branched_from=family.id OR f.dispatched_from=family.id \
                WHERE f.project_id=? AND f.parent_frame_id=f.id AND f.exploration_id IS NULL \
                  AND f.status<>'deleted' AND family.depth < 32 \
             ) SELECT f.id, f.dispatched_from IS NOT NULL FROM family JOIN frames f ON f.id=family.id \
             WHERE family.id<>? GROUP BY f.id ORDER BY MAX(family.depth) DESC, f.id",
        )
        .bind(frame_id)
        .bind(project_id)
        .bind(project_id)
        .bind(frame_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, subagent)| SessionDescendant { id, subagent })
            .collect())
    }

    /// Let a conversation's direct branches and subagents stand alone, so the
    /// conversation can be deleted without them.
    pub async fn detach_session_children(&self, frame_id: &str, project_id: &str) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.detach_session_children(frame_id, project_id)).await;
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM frames WHERE id=? AND project_id=? AND parent_frame_id=id)",
        )
        .bind(frame_id)
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        if !exists {
            anyhow::bail!("Session not found");
        }
        let mut tx = self.begin_write().await?;
        detach_child_rows(&mut tx, frame_id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn list_project_frame_ids(&self, project_id: &str) -> Result<Vec<String>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_project_frame_ids(project_id)).await;
        }
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT id FROM frames WHERE project_id=? ORDER BY id")
                .bind(project_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    pub async fn frame_project_id(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.frame_project_id(frame_id)).await;
        }
        let row: Option<(String,)> = sqlx::query_as("SELECT project_id FROM frames WHERE id=?")
            .bind(frame_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|value| value.0))
    }

    /// Conversation operations must not revive ownership tombstones retained
    /// for artifacts or Runs. Lineage readers still use `frame_project_id`.
    pub async fn live_frame_project_id(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.live_frame_project_id(frame_id)).await;
        }
        Ok(
            sqlx::query_scalar("SELECT project_id FROM frames WHERE id=? AND status<>'deleted'")
                .bind(frame_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// The root conversation that most recently accepted a user message,
    /// across every project. Assistant/tool messages do not move this pointer:
    /// callers use it as a deterministic cold-start fallback for cross-surface
    /// conversation routing.
    pub async fn last_user_message_session(&self) -> Result<Option<(String, String)>> {
        if let Some(stores) = self.available_projects().await? {
            let mut latest: Option<(i64, String, String)> = None;
            for store in stores {
                let row: Option<(i64,String,String)> = sqlx::query_as(&format!("SELECT m.ts,m.frame_id,f.project_id FROM messages m JOIN frames f ON f.id=m.frame_id WHERE m.role='user' AND f.parent_frame_id=f.id AND f.exploration_id IS NULL AND {} ORDER BY m.ts DESC,m.rowid DESC LIMIT 1", store.session_shelved_sql(Some(false)).await?)).fetch_optional(&store.pool).await?;
                if row > latest {
                    latest = row;
                }
            }
            return Ok(latest.map(|(_, frame, project)| (frame, project)));
        }
        let row: Option<(String, String)> = sqlx::query_as(&format!(
            "SELECT m.frame_id, f.project_id \
             FROM messages m JOIN frames f ON f.id=m.frame_id \
             WHERE m.role='user' AND f.parent_frame_id=f.id AND f.exploration_id IS NULL \
             AND {} ORDER BY m.ts DESC, m.rowid DESC LIMIT 1",
            self.session_shelved_sql(Some(false)).await?,
        ))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Newest sessions across ALL projects, for the landing "Recent sessions" list.
    pub async fn list_recent_sessions(
        &self,
        limit: i64,
    ) -> Result<Vec<(String, String, String, i64)>> {
        Ok(self
            .list_recent_sessions_detail(limit)
            .await?
            .into_iter()
            .map(|r| (r.id, r.project_id, r.title, r.created_at))
            .collect())
    }

    /// Recent sessions with last-turn metadata for the projects dashboard.
    ///
    /// Deliberately requires a user turn, unlike `list_sessions_page` (#888):
    /// a named-but-unused draft has no activity to rank as "recent".
    pub async fn list_recent_sessions_detail(
        &self,
        limit: i64,
    ) -> Result<Vec<RecentSessionDetail>> {
        if let Some(stores) = self.available_projects().await? {
            let mut result = Vec::new();
            for store in stores {
                result.extend(Box::pin(store.list_recent_sessions_detail(limit)).await?);
            }
            result.sort_by(|a, b| b.activity_at.cmp(&a.activity_at).then(b.id.cmp(&a.id)));
            if limit >= 0 {
                result.truncate(limit as usize);
            }
            return Ok(result);
        }
        let sql = format!(
            "SELECT f.id AS id, f.project_id AS pid, f.created_at AS created_at, f.title AS custom_title, \
                (SELECT content FROM messages m WHERE m.frame_id = f.id AND m.role='user' ORDER BY m.seq ASC LIMIT 1) AS first_user, \
                (SELECT role FROM messages m WHERE m.frame_id = f.id ORDER BY m.seq DESC LIMIT 1) AS last_role, \
                (SELECT COALESCE(MAX(ts), f.updated_at) FROM messages m WHERE m.frame_id = f.id) AS activity_at, \
                (SELECT COALESCE(MAX(ts), f.updated_at) FROM messages m WHERE m.frame_id = f.id) > f.seen_at AS unseen \
             FROM frames f \
             WHERE f.parent_frame_id = f.id \
               AND f.exploration_id IS NULL \
               AND f.project_id NOT LIKE 'assistant:%' \
               AND {used} ORDER BY activity_at DESC, f.rowid DESC LIMIT ?",
            used = format!("({SESSION_HAS_USER_TURN_SQL}) AND ({})", self.session_shelved_sql(Some(false)).await?),
        );
        let rows = sqlx::query(&sql).bind(limit).fetch_all(&self.pool).await?;
        let mut out = vec![];
        for row in rows {
            let id: String = row.try_get("id")?;
            let pid: String = row.try_get("pid")?;
            let created: i64 = row.try_get("created_at")?;
            let activity_at: i64 = row.try_get("activity_at")?;
            let custom_title: Option<String> = row.try_get("custom_title")?;
            let first_user: Option<String> = row.try_get("first_user")?;
            let last_role: Option<String> = row.try_get("last_role")?;
            let unseen: bool = row.try_get("unseen")?;
            let title = session_display_title(custom_title, first_user);
            out.push(RecentSessionDetail {
                id,
                project_id: pid,
                title,
                created_at: created,
                activity_at,
                last_role,
                unseen,
            });
        }
        Ok(out)
    }

    /// Last message role and unseen flag per saved session in a project (for
    /// dashboard counts). Exploration frames have their own sidebar surface and
    /// are excluded, just as in session search and recent conversations.
    ///
    /// Deliberately requires a user turn, unlike `list_sessions_page` (#888):
    /// a message-less draft has no last role, and `last_role_needs_you(None)`
    /// is false anyway, so including it could only add noise.
    pub async fn list_session_last_roles(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, Option<String>, bool)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_session_last_roles(project_id)).await;
        }
        let sql = format!(
            "SELECT f.id AS id, \
                (SELECT role FROM messages m WHERE m.frame_id = f.id ORDER BY m.seq DESC LIMIT 1) AS last_role, \
                (SELECT COALESCE(MAX(ts), f.updated_at) FROM messages m WHERE m.frame_id = f.id) > f.seen_at AS unseen \
             FROM frames f \
             WHERE f.project_id = ? AND f.parent_frame_id = f.id \
               AND f.exploration_id IS NULL \
               AND {used}",
            used = format!("({SESSION_HAS_USER_TURN_SQL}) AND ({})", self.session_shelved_sql(Some(false)).await?),
        );
        let rows = sqlx::query(&sql)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get("id")?,
                    r.try_get("last_role")?,
                    r.try_get("unseen")?,
                ))
            })
            .collect()
    }

    /// Record that the user has viewed this session's current transcript:
    /// snapshot `seen_at` to the latest activity so status checks can treat
    /// anything newer as unseen. Unit-agnostic — no wall clock involved.
    pub async fn mark_frame_seen(&self, id: &str) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", id).await? {
            return Box::pin(store.mark_frame_seen(id)).await;
        }
        sqlx::query(
            "UPDATE frames SET seen_at = \
                (SELECT COALESCE(MAX(ts), frames.updated_at) FROM messages m WHERE m.frame_id = frames.id) \
             WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn create_frame(
        &self,
        id: &str,
        project_id: &str,
        agent_name: &str,
        model: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.create_frame(id, project_id, agent_name, model)).await;
        }
        let now = chrono::Utc::now().timestamp();
        let sql = "INSERT INTO frames(id,parent_frame_id,root_frame_id,agent_name,status,project_id,model,input_tokens,output_tokens,created_at,updated_at,completed_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,NULL)";
        sqlx::query(sql)
            .bind(id)
            .bind(id)
            .bind(id)
            .bind(agent_name)
            .bind("running")
            .bind(project_id)
            .bind(model)
            .bind(0i64)
            .bind(0i64)
            .bind(now)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn create_child_frame(
        &self,
        id: &str,
        parent_frame_id: &str,
        project_id: &str,
        agent_name: &str,
        model: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.create_child_frame(
                id,
                parent_frame_id,
                project_id,
                agent_name,
                model,
            ))
            .await;
        }
        let now = chrono::Utc::now().timestamp();
        let inserted = sqlx::query(
            "INSERT INTO frames(\
                id,parent_frame_id,root_frame_id,agent_name,status,project_id,model,reasoning_effort,service_tier,subagent_model,exploration_id,\
                input_tokens,output_tokens,created_at,updated_at,completed_at\
             ) SELECT ?,id,COALESCE(root_frame_id,id),?,'running',project_id,?,reasoning_effort,service_tier,subagent_model,exploration_id,0,0,?,?,NULL \
             FROM frames WHERE id=? AND project_id=?",
        )
        .bind(id)
        .bind(agent_name)
        .bind(model)
        .bind(now)
        .bind(now)
        .bind(parent_frame_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() != 1 {
            anyhow::bail!("Parent conversation not found");
        }
        Ok(())
    }

    pub async fn root_frame_id(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.root_frame_id(frame_id)).await;
        }
        Ok(sqlx::query_scalar::<_, Option<String>>(
            "SELECT COALESCE(root_frame_id, id) FROM frames WHERE id=?",
        )
        .bind(frame_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten())
    }

    pub async fn frame_model(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.frame_model(frame_id)).await;
        }
        Ok(
            sqlx::query_scalar::<_, Option<String>>("SELECT model FROM frames WHERE id=?")
                .bind(frame_id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }

    /// Per-conversation reasoning-effort override. `None` inherits the bound
    /// model profile; an empty string explicitly requests the provider default.
    pub async fn frame_reasoning_effort(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.frame_reasoning_effort(frame_id)).await;
        }
        Ok(sqlx::query_scalar::<_, Option<String>>(
            "SELECT reasoning_effort FROM frames WHERE id=?",
        )
        .bind(frame_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten())
    }

    /// Per-conversation service-tier override. `None` inherits the bound
    /// model profile; `Some("")` explicitly selects provider default.
    pub async fn frame_service_tier(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.frame_service_tier(frame_id)).await;
        }
        Ok(
            sqlx::query_scalar::<_, Option<String>>("SELECT service_tier FROM frames WHERE id=?")
                .bind(frame_id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }

    /// Per-conversation subagent model override. `None` follows the global
    /// subagent default; `Some("")` explicitly follows this conversation's own
    /// model; any other value is a chat profile id.
    pub async fn frame_subagent_model(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.frame_subagent_model(frame_id)).await;
        }
        Ok(
            sqlx::query_scalar::<_, Option<String>>("SELECT subagent_model FROM frames WHERE id=?")
                .bind(frame_id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }

    pub async fn set_frame_subagent_model(
        &self,
        frame_id: &str,
        project_id: &str,
        subagent_model: Option<&str>,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.set_frame_subagent_model(frame_id, project_id, subagent_model))
                .await;
        }
        let updated = sqlx::query(
            "UPDATE frames SET subagent_model=?,updated_at=? WHERE id=? AND project_id=?",
        )
        .bind(subagent_model)
        .bind(chrono::Utc::now().timestamp())
        .bind(frame_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() != 1 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    /// Overwrite a frame's created/updated timestamps. Used by importers so
    /// external conversations keep their original chronology in the sidebar.
    pub async fn set_frame_timestamps(
        &self,
        frame_id: &str,
        created_at: i64,
        updated_at: i64,
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.set_frame_timestamps(frame_id, created_at, updated_at)).await;
        }
        sqlx::query("UPDATE frames SET created_at=?,updated_at=? WHERE id=?")
            .bind(created_at)
            .bind(updated_at)
            .bind(frame_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_frame_model(
        &self,
        frame_id: &str,
        project_id: &str,
        model: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.set_frame_model(frame_id, project_id, model)).await;
        }
        let updated =
            sqlx::query("UPDATE frames SET model=?,updated_at=? WHERE id=? AND project_id=?")
                .bind(model)
                .bind(chrono::Utc::now().timestamp())
                .bind(frame_id)
                .bind(project_id)
                .execute(&self.pool)
                .await?;
        if updated.rows_affected() != 1 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    pub async fn set_frame_reasoning_effort(
        &self,
        frame_id: &str,
        project_id: &str,
        reasoning_effort: Option<&str>,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.set_frame_reasoning_effort(
                frame_id,
                project_id,
                reasoning_effort,
            ))
            .await;
        }
        let updated = sqlx::query(
            "UPDATE frames SET reasoning_effort=?,updated_at=? WHERE id=? AND project_id=?",
        )
        .bind(reasoning_effort)
        .bind(chrono::Utc::now().timestamp())
        .bind(frame_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() != 1 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    pub async fn set_frame_service_tier(
        &self,
        frame_id: &str,
        project_id: &str,
        service_tier: Option<&str>,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.set_frame_service_tier(frame_id, project_id, service_tier))
                .await;
        }
        let updated = sqlx::query(
            "UPDATE frames SET service_tier=?,updated_at=? WHERE id=? AND project_id=?",
        )
        .bind(service_tier)
        .bind(chrono::Utc::now().timestamp())
        .bind(frame_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() != 1 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    pub async fn append_message(&self, frame_id: &str, seq: i64, msg: &Message) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.append_message(frame_id, seq, msg)).await;
        }
        insert_message_row(&self.pool, frame_id, seq, msg).await
    }

    /// Append an external conversation's new turns atomically. Keep the
    /// original message ids and seq-bound links, and reject a stale reader.
    pub async fn append_imported_messages(
        &self,
        frame_id: &str,
        cursor: &MessageLogCursor,
        messages: &[Message],
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.append_imported_messages(frame_id, cursor, messages)).await;
        }
        let mut tx = self.begin_write().await?;
        let current: Option<(i64, i64, String, i64)> = sqlx::query_as(
            "SELECT m.epoch,m.seq,m.id, \
             (SELECT COUNT(*) FROM messages WHERE frame_id=m.frame_id AND epoch=m.epoch) \
             FROM messages m JOIN frames f ON f.id=m.frame_id AND f.head_epoch=m.epoch \
             WHERE m.frame_id=? ORDER BY m.seq DESC LIMIT 1",
        )
        .bind(frame_id)
        .fetch_optional(&mut *tx)
        .await?;
        anyhow::ensure!(
            current == Some((cursor.epoch, cursor.seq, cursor.id.clone(), cursor.rows)),
            "Conversation changed while importing"
        );
        for (index, message) in messages.iter().enumerate() {
            insert_message_row(&mut *tx, frame_id, cursor.seq + index as i64 + 1, message).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Rebuild a frame's model context from scratch as epoch 0 (session
    /// import, seed data, exploration clones, interrupted-turn rollback).
    /// Only the `messages` rows are rewritten — the session_ui_events visual
    /// transcript keeps the full history on purpose. Resource links and turn
    /// undo anchor to message seqs, which a rewrite invalidates, so they are
    /// dropped too. Compaction does not go through here any more: it opens a
    /// new context epoch (`open_context_epoch`) and leaves seqs stable.
    /// Deletes and inserts share one write transaction: an interruption
    /// mid-replace leaves the previous transcript fully intact instead of an
    /// emptied or half-written frame.
    pub async fn replace_messages(&self, frame_id: &str, msgs: &[Message]) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.replace_messages(frame_id, msgs)).await;
        }
        let mut tx = self.begin_write().await?;
        replace_message_rows(&mut tx, frame_id, msgs).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Rewrite a frame's persisted system prompt (the first `system` message)
    /// in place, e.g. to reload AGENTS.md / WISP.md into a long-lived session.
    /// Unlike `replace_messages`, other messages and resource links are
    /// untouched. Returns false when the frame has no system message.
    pub async fn replace_system_message(&self, frame_id: &str, msg: &Message) -> Result<bool> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.replace_system_message(frame_id, msg)).await;
        }
        let content = serde_json::to_string(&msg.content)?;
        let updated = sqlx::query(&format!(
            "UPDATE messages SET content=? WHERE frame_id=? AND role='system' \
             AND seq=(SELECT MIN(seq) FROM messages m WHERE m.frame_id=? AND role='system' \
                      AND {HEAD_EPOCH_ROWS})"
        ))
        .bind(content)
        .bind(frame_id)
        .bind(frame_id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// Batch-load each frame's persisted system prompt content (JSON), keyed
    /// by frame id. Frames without a system message are absent from the map.
    pub async fn load_system_messages(
        &self,
        frame_ids: &[String],
    ) -> Result<std::collections::HashMap<String, String>> {
        if self.registry.is_some() && self.project_scope.is_none() {
            // Route only the requested frames. Scanning every project makes a
            // healthy session's rules depend on unrelated offline workspaces.
            let mut groups: HashMap<Option<String>, (Store, Vec<String>)> = HashMap::new();
            for id in frame_ids {
                let store = self
                    .route_entity("frames", "id", id)
                    .await?
                    .unwrap_or_else(|| Self {
                        pool: self.pool.clone(),
                        registry: None,
                        project_scope: None,
                    });
                groups
                    .entry(store.project_scope.clone())
                    .or_insert_with(|| (store, Vec::new()))
                    .1
                    .push(id.clone());
            }
            let mut result = std::collections::HashMap::new();
            for (store, ids) in groups.into_values() {
                let value = Box::pin(store.load_system_messages(&ids)).await?;
                result.extend(value);
            }
            return Ok(result);
        }
        let mut map = std::collections::HashMap::new();
        if frame_ids.is_empty() {
            return Ok(map);
        }
        let mut qb: sqlx::QueryBuilder<'_, sqlx::Sqlite> = sqlx::QueryBuilder::new(format!(
            "SELECT frame_id, content FROM messages m WHERE role='system' AND {HEAD_EPOCH_ROWS} \
             AND seq=(SELECT MIN(seq) FROM messages mm WHERE mm.frame_id=m.frame_id \
                      AND mm.role='system' AND mm.epoch=m.epoch) \
             AND frame_id IN ("
        ));
        let mut separated = qb.separated(", ");
        for id in frame_ids {
            separated.push_bind(id);
        }
        separated.push_unseparated(")");
        let rows: Vec<(String, String)> = qb
            .build_query_as::<(String, String)>()
            .fetch_all(&self.pool)
            .await?;
        for (frame_id, content) in rows {
            map.insert(frame_id, content);
        }
        Ok(map)
    }

    /// Rows in the head epoch (what `load_messages` would return).
    pub async fn message_count(&self, frame_id: &str) -> Result<i64> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.message_count(frame_id)).await;
        }
        Ok(sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM messages m WHERE m.frame_id=? AND {HEAD_EPOCH_ROWS}"
        ))
        .bind(frame_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Durable seq cursor for a frame: `COALESCE(MAX(seq), 0)`.
    ///
    /// This is the source of truth for `last_seq` recovery. Do not use
    /// `messages.len()` or `COUNT(*)` — gaps make those diverge from `MAX(seq)`.
    pub async fn max_message_seq(&self, frame_id: &str) -> Result<i64> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.max_message_seq(frame_id)).await;
        }
        Ok(
            sqlx::query_scalar("SELECT COALESCE(MAX(seq),0) FROM messages WHERE frame_id=?")
                .bind(frame_id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Drop model-context rows with `seq > keep_seq` and the seq-anchored
    /// records that pointed at them, leaving the visual transcript alone.
    /// Used to roll an interrupted turn out of the context while its rows stay
    /// visible as history. `keep_seq` must lie in the head epoch; frozen
    /// epochs always sit below it and are never touched.
    pub async fn truncate_model_context(&self, frame_id: &str, keep_seq: i64) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.truncate_model_context(frame_id, keep_seq)).await;
        }
        let mut tx = self.begin_write().await?;
        for statement in [
            "DELETE FROM message_resource_links WHERE frame_id=? AND message_seq>?",
            "DELETE FROM turn_file_undo WHERE frame_id=? AND user_message_seq>?",
            "DELETE FROM messages WHERE frame_id=? AND seq>?",
        ] {
            sqlx::query(statement)
                .bind(frame_id)
                .bind(keep_seq)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Drop persisted turns after `keep` (seq is 1-based; keep=3 retains seq 1..=3).
    /// `keep` is a durable message seq in the current head epoch. After a
    /// compaction, use `rewind_to_seq` to restore an older epoch.
    pub async fn truncate_messages(&self, frame_id: &str, keep: i64) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.truncate_messages(frame_id, keep)).await;
        }
        let epoch = self.frame_head_epoch(frame_id).await?;
        self.rewind_to_seq(frame_id, epoch, keep).await
    }

    pub(crate) async fn truncate_message_rows(
        tx: &mut Transaction<'_, Sqlite>,
        frame_id: &str,
        keep: i64,
    ) -> Result<()> {
        truncate_message_rows(tx, frame_id, keep).await
    }

    #[cfg(test)]
    pub(crate) async fn replace_message_rows_for_test(
        tx: &mut Transaction<'_, Sqlite>,
        frame_id: &str,
        msgs: &[Message],
    ) -> Result<()> {
        replace_message_rows(tx, frame_id, msgs).await
    }
}

pub(crate) fn message_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<(i64, Message)> {
    let seq: i64 = row.try_get("seq")?;
    let role: String = row.try_get("role")?;
    let content_json: String = row.try_get("content")?;
    let content: wisp_llm::Content =
        serde_json::from_str(&content_json).unwrap_or(wisp_llm::Content::text(""));
    let tool_calls_json: Option<String> = row.try_get("tool_calls")?;
    let tool_calls: Vec<wisp_llm::ToolCall> = tool_calls_json
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let tool_call_id: Option<String> = row.try_get("tool_call_id")?;
    let tool_name: Option<String> = row.try_get("tool_name")?;
    let reasoning: Option<String> = row.try_get("reasoning")?;
    let ts: i64 = row.try_get("ts")?;
    let model_name: Option<String> = row.try_get("model_name")?;
    Ok((
        seq,
        Message {
            role: parse_role(&role),
            content,
            tool_calls,
            tool_call_id,
            tool_name,
            reasoning,
            ts,
            model_name,
        },
    ))
}

/// Insert into the frame's head epoch (the context the model sees now).
pub(crate) async fn insert_message_row<'e, E>(
    executor: E,
    frame_id: &str,
    seq: i64,
    msg: &Message,
) -> Result<()>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    insert_message_row_in_epoch(executor, frame_id, None, seq, msg).await
}

/// `epoch = None` resolves to the frame's current `head_epoch` at insert time
/// (0 when the frame row is missing). Compaction passes the new epoch
/// explicitly; `replace_message_rows` passes 0.
pub(crate) async fn insert_message_row_in_epoch<'e, E>(
    executor: E,
    frame_id: &str,
    epoch: Option<i64>,
    seq: i64,
    msg: &Message,
) -> Result<()>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let id = uuid::Uuid::new_v4().to_string();
    let role = if msg.role == wisp_llm::Role::User
        && msg.tool_name.as_deref() == Some(super::AGENT_WORKFLOW_COMPLETION_TOOL)
    {
        "internal".into()
    } else {
        format!("{:?}", msg.role).to_ascii_lowercase()
    };
    let content = serde_json::to_string(&msg.content)?;
    let tool_calls = if msg.tool_calls.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&msg.tool_calls)?)
    };
    sqlx::query(
        "INSERT INTO messages(id,frame_id,seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name,epoch) \
         VALUES(?,?,?,?,?,?,?,?,?,?,?,COALESCE(?,(SELECT head_epoch FROM frames WHERE id=?),0))",
    )
        .bind(id).bind(frame_id).bind(seq).bind(role).bind(content)
        .bind(tool_calls)
        .bind(msg.tool_call_id.as_deref())
        .bind(msg.tool_name.as_deref())
        .bind(msg.reasoning.as_deref())
        .bind(msg.ts)
        .bind(msg.model_name.as_deref())
        .bind(epoch)
        .bind(frame_id)
        .execute(executor).await?;
    Ok(())
}

async fn replace_message_rows(
    tx: &mut Transaction<'_, Sqlite>,
    frame_id: &str,
    msgs: &[Message],
) -> Result<()> {
    // A wholesale rewrite gives every message a new seq identity.
    sqlx::query("DELETE FROM session_timer_turns WHERE frame_id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM message_resource_links WHERE frame_id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    // #973/#978: undo rows key off pre-compaction seqs. Mapping them onto the
    // rewritten 1..n seqs needs a stable turn/message id; wipe instead.
    sqlx::query("DELETE FROM turn_file_undo WHERE frame_id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM messages WHERE frame_id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    // A wholesale rewrite starts the frame's context history over: epoch 0
    // only, no frozen epochs left behind.
    sqlx::query("DELETE FROM context_epochs WHERE frame_id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE frames SET head_epoch=0 WHERE id=?")
        .bind(frame_id)
        .execute(&mut **tx)
        .await?;
    for (i, msg) in msgs.iter().enumerate() {
        insert_message_row_in_epoch(&mut **tx, frame_id, Some(0), (i + 1) as i64, msg).await?;
    }
    Ok(())
}

/// Reconcile branch provenance before removing a mainline suffix.
///
/// A merge summary is persisted at the real mainline tail even though its UI
/// card is projected back to the branch checkpoint. Removing that tail revokes
/// the merge. A checkpoint itself remains valid only while its concrete anchor
/// is retained: `before_user` needs that user message, while `after_response`
/// also needs a retained assistant reply for the turn.
async fn visual_retained_turns(
    tx: &mut Transaction<'_, Sqlite>,
    frame_id: &str,
) -> Result<Vec<bool>> {
    let rows = sqlx::query(
        "SELECT json_extract(event_json,'$.kind') AS kind, \
         json_extract(event_json,'$.text') AS text \
         FROM session_ui_events WHERE frame_id=? \
         AND json_extract(event_json,'$.kind') IN ('User','Text') ORDER BY seq",
    )
    .bind(frame_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut turns = Vec::<bool>::new();
    for row in rows {
        let kind: String = row.try_get("kind")?;
        match kind.as_str() {
            "User" => {
                let Some(text) = row.try_get::<Option<String>, _>("text")? else {
                    continue;
                };
                if is_compaction_checkpoint(&text) {
                    continue;
                }
                turns.push(false);
            }
            "Text" => {
                if let Some(has_reply) = turns.last_mut() {
                    *has_reply = true;
                }
            }
            _ => {}
        }
    }
    Ok(turns)
}

pub(crate) async fn reconcile_session_branches_after_truncate(
    tx: &mut Transaction<'_, Sqlite>,
    frame_id: &str,
    keep: i64,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM session_branch_merges WHERE source_frame_id=? AND summary_message_seq>?",
    )
    .bind(frame_id)
    .bind(keep)
    .execute(&mut **tx)
    .await?;

    let mut retained_turns = visual_retained_turns(tx, frame_id).await?;
    if retained_turns.is_empty() {
        let retained = sqlx::query(
            "SELECT role,content,tool_name FROM messages WHERE frame_id=? AND seq<=? ORDER BY seq",
        )
        .bind(frame_id)
        .bind(keep)
        .fetch_all(&mut **tx)
        .await?;
        for row in retained {
            let role: String = row.try_get("role")?;
            let tool_name: Option<String> = row.try_get("tool_name")?;
            if role == "user"
                && tool_name.as_deref() != Some(crate::AGENT_WORKFLOW_COMPLETION_TOOL)
                && row
                    .try_get::<Option<String>, _>("content")?
                    .and_then(|content| serde_json::from_str::<wisp_llm::Content>(&content).ok())
                    .is_some_and(|content| {
                        !content.as_text().trim().is_empty()
                            && !is_compaction_checkpoint(&content.as_text())
                    })
            {
                retained_turns.push(false);
            } else if role == "assistant" {
                if let Some(has_reply) = retained_turns.last_mut() {
                    *has_reply = true;
                }
            }
        }
    }

    let branches = sqlx::query(
        "SELECT id,branch_point_user_index,branch_point_kind FROM frames WHERE branched_from=? \
         AND branch_point_user_index IS NOT NULL AND branch_point_kind IN ('before_user','after_response')",
    )
    .bind(frame_id)
    .fetch_all(&mut **tx)
    .await?;
    for branch in branches {
        let id: String = branch.try_get("id")?;
        let user_index = usize::try_from(branch.try_get::<i64, _>("branch_point_user_index")?)?;
        let kind: String = branch.try_get("branch_point_kind")?;
        let checkpoint_retained = match kind.as_str() {
            "before_user" => user_index < retained_turns.len(),
            "after_response" => retained_turns.get(user_index).copied() == Some(true),
            _ => false,
        };
        if !checkpoint_retained {
            sqlx::query("UPDATE frames SET branch_point_kind='orphaned' WHERE id=?")
                .bind(id)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

async fn truncate_message_rows(
    tx: &mut Transaction<'_, Sqlite>,
    frame_id: &str,
    keep: i64,
) -> Result<()> {
    // Rewind may remove the timer itself and later reuse its seq numbers.
    // Never let an obsolete ownership range delete newly written human turns.
    sqlx::query(
        "DELETE FROM session_timer_turns WHERE frame_id=? AND COALESCE(end_seq,start_seq)>?",
    )
    .bind(frame_id)
    .bind(keep)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM message_resource_links WHERE frame_id=? AND message_seq>?")
        .bind(frame_id)
        .bind(keep)
        .execute(&mut **tx)
        .await?;
    // A cut that stays inside a new discussion (the head epoch, opened with
    // only its system row) keeps that discussion's divider. The divider sits
    // after the previous discussion's last boundary, so the boundary cut alone
    // would drop it while the model context stays fresh.
    let divider: Option<i64> = sqlx::query_scalar(
        "SELECT ce.ui_event_seq FROM context_epochs ce JOIN frames f \
         ON f.id=ce.frame_id AND f.head_epoch=ce.epoch \
         WHERE ce.frame_id=? AND ce.strategy=? AND ce.first_seq<=?",
    )
    .bind(frame_id)
    .bind(crate::NEW_DISCUSSION_STRATEGY)
    .bind(keep)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    sqlx::query(
        "DELETE FROM session_ui_events WHERE frame_id=? AND seq > MAX(COALESCE((\
             SELECT MAX(seq) FROM session_ui_events WHERE frame_id=? \
             AND json_extract(event_json,'$.kind')='MessageBoundary' \
             AND CAST(json_extract(event_json,'$.seq') AS INTEGER)<=?), 0), ?)",
    )
    .bind(frame_id)
    .bind(frame_id)
    .bind(keep)
    .bind(divider.unwrap_or(0))
    .execute(&mut **tx)
    .await?;
    let retained_turns: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM session_ui_events WHERE frame_id=? \
         AND json_extract(event_json,'$.kind')='User'",
    )
    .bind(frame_id)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM project_state_revisions WHERE frame_id=? AND turn_index>=?")
        .bind(frame_id)
        .bind(retained_turns)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM session_reviews WHERE frame_id = ? AND message_seq > ?")
        .bind(frame_id)
        .bind(keep)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM messages WHERE frame_id = ? AND seq > ?")
        .bind(frame_id)
        .bind(keep)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM turn_file_undo WHERE frame_id = ? AND user_message_seq > ?")
        .bind(frame_id)
        .bind(keep)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

impl Store {
    /// Load all messages for a frame, ordered by sequence.
    pub async fn load_messages(&self, frame_id: &str) -> Result<Vec<Message>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_messages(frame_id)).await;
        }
        Ok(self
            .load_messages_with_seq(frame_id)
            .await?
            .into_iter()
            .map(|(_, message)| message)
            .collect())
    }

    /// Load only the newest complete user turns as bounded text previews,
    /// without UI events, reviews, resources, reasoning, image data, or full
    /// tool-call arguments. This is for secondary model calls (for example
    /// follow-up suggestions), not transcript rendering or agent recovery.
    pub async fn load_recent_turn_preview_messages(
        &self,
        frame_id: &str,
        turn_limit: usize,
    ) -> Result<Vec<Message>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_recent_turn_preview_messages(frame_id, turn_limit)).await;
        }
        let rows = sqlx::query(&format!(
            "WITH recent_user_turns AS (\
                 SELECT seq FROM messages m \
                 WHERE m.frame_id=? AND role='user' AND tool_name IS NULL AND {LIVE_LOG_ROWS} \
                 ORDER BY seq DESC LIMIT ?\
             ), start_seq AS (SELECT MIN(seq) AS seq FROM recent_user_turns) \
             SELECT seq,role,json_quote(substr(\
                 CASE json_type(content) \
                     WHEN 'text' THEN json_extract(content,'$') \
                     WHEN 'array' THEN COALESCE((\
                         SELECT group_concat(json_extract(part.value,'$.text'),'\n') \
                         FROM json_each(content) AS part \
                         WHERE json_extract(part.value,'$.type')='text'\
                     ),'') ELSE '' END,1,\
                 CASE WHEN role='tool' AND COALESCE(tool_name,'') NOT IN \
                     ('attempt_completion','propose_plan','ask_user') THEN ? ELSE ? END\
             )) AS content,NULL AS tool_calls,tool_call_id,tool_name,NULL AS reasoning,ts,model_name \
             FROM messages m WHERE m.frame_id=? AND {LIVE_LOG_ROWS} \
             AND seq>=COALESCE((SELECT seq FROM start_seq), 0) ORDER BY seq ASC"
        ))
        .bind(frame_id)
        .bind(turn_limit.max(1) as i64)
        .bind(RECENT_TURN_TOOL_PREVIEW_MAX_CHARS as i64)
        .bind(RECENT_TURN_PREVIEW_MAX_CHARS as i64)
        .bind(frame_id)
        .fetch_all(&self.pool)
        .await?;
        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            let role: String = row.try_get("role")?;
            let content_json: String = row.try_get("content")?;
            let content: wisp_llm::Content =
                serde_json::from_str(&content_json).unwrap_or(wisp_llm::Content::text(""));
            let tool_calls_json: Option<String> = row.try_get("tool_calls")?;
            messages.push(Message {
                role: parse_role(&role),
                content,
                tool_calls: tool_calls_json
                    .and_then(|value| serde_json::from_str(&value).ok())
                    .unwrap_or_default(),
                tool_call_id: row.try_get("tool_call_id")?,
                tool_name: row.try_get("tool_name")?,
                reasoning: row.try_get("reasoning")?,
                ts: row.try_get("ts")?,
                model_name: row.try_get("model_name")?,
            });
        }
        Ok(messages)
    }

    /// Load the durable user-authored turns used by the conversation outline,
    /// including when each question was sent and its final assistant reply.
    pub async fn load_session_user_messages(
        &self,
        frame_id: &str,
    ) -> Result<Vec<(i64, String, i64, Option<i64>)>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_session_user_messages(frame_id)).await;
        }
        let rows = sqlx::query(&format!(
            "SELECT seq,role,content,ts FROM messages m \
             WHERE m.frame_id=? AND role IN ('user','assistant') AND {LIVE_LOG_ROWS} ORDER BY seq"
        ))
        .bind(frame_id)
        .fetch_all(&self.pool)
        .await?;
        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            let seq: i64 = row.try_get("seq")?;
            let role: String = row.try_get("role")?;
            let ts: i64 = row.try_get("ts")?;
            if role == "assistant" {
                if ts > 0 {
                    if let Some((_, _, _, response_at)) = messages.last_mut() {
                        *response_at = Some(ts);
                    }
                }
                continue;
            }
            let content_json: String = row.try_get("content")?;
            let content: wisp_llm::Content =
                serde_json::from_str(&content_json).unwrap_or(wisp_llm::Content::text(""));
            let text = content.as_text();
            if !is_compaction_checkpoint(&text) {
                messages.push((seq, text, ts, None));
            }
        }
        Ok(messages)
    }

    /// Load the head-epoch messages (the context the model sees now) with
    /// their durable sequence numbers. Readers use the sequence as a stable
    /// evidence locator even when one large transcript is split across
    /// several model calls. Frozen epochs are reachable through
    /// `load_messages_in_epoch` / `load_messages_all_epochs`.
    pub async fn load_messages_with_seq(&self, frame_id: &str) -> Result<Vec<(i64, Message)>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_messages_with_seq(frame_id)).await;
        }
        let rows = sqlx::query(&format!(
            "SELECT seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name \
             FROM messages m WHERE m.frame_id=? AND {HEAD_EPOCH_ROWS} ORDER BY seq ASC"
        ))
        .bind(frame_id)
        .fetch_all(&self.pool)
        .await?;
        let mut out = vec![];
        for row in rows {
            match message_from_row(&row) {
                Ok(item) => out.push(item),
                Err(error) => {
                    tracing::warn!(frame_id, %error, "skipping unreadable message row");
                }
            }
        }
        Ok(out)
    }

    /// Head-epoch messages appended after `cursor`, for pollers that fold a
    /// conversation incrementally instead of reloading it every tick.
    ///
    /// The cursor is trusted only while the log below it is unchanged: same
    /// head epoch, same row count up to its seq, and the same row at its seq.
    /// Compaction, rewind, undo and timer replacement all break one of those,
    /// and the result then carries the whole head epoch with `reset` set. The
    /// checks and the read share one snapshot, so a concurrent rewrite cannot
    /// slip between them.
    pub async fn load_messages_since(
        &self,
        frame_id: &str,
        cursor: Option<&MessageLogCursor>,
    ) -> Result<MessageLogDelta> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_messages_since(frame_id, cursor)).await;
        }
        let mut tx = self.pool.begin().await?;
        let epoch: i64 =
            sqlx::query_scalar("SELECT COALESCE((SELECT head_epoch FROM frames WHERE id=?),0)")
                .bind(frame_id)
                .fetch_one(&mut *tx)
                .await?;
        let mut resume = None;
        if let Some(cursor) = cursor.filter(|cursor| cursor.epoch == epoch) {
            let (rows, id): (i64, Option<String>) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM messages \
                         WHERE frame_id=?1 AND epoch=?2 AND seq<=?3), \
                        (SELECT id FROM messages WHERE frame_id=?1 AND epoch=?2 AND seq=?3)",
            )
            .bind(frame_id)
            .bind(epoch)
            .bind(cursor.seq)
            .fetch_one(&mut *tx)
            .await?;
            if rows == cursor.rows && id.as_deref() == Some(cursor.id.as_str()) {
                resume = Some(cursor);
            }
        }
        let rows = sqlx::query(
            "SELECT id,seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name \
             FROM messages WHERE frame_id=? AND epoch=? AND seq>? ORDER BY seq ASC",
        )
        .bind(frame_id)
        .bind(epoch)
        .bind(resume.map_or(i64::MIN, |cursor| cursor.seq))
        .fetch_all(&mut *tx)
        .await?;
        let mut messages = Vec::with_capacity(rows.len());
        let mut last = None;
        for row in rows {
            match message_from_row(&row) {
                Ok((seq, message)) => {
                    last = Some((seq, row.try_get::<String, _>("id")?));
                    messages.push(message);
                }
                Err(error) => {
                    tracing::warn!(frame_id, %error, "skipping unreadable message row");
                }
            }
        }
        let next = match last {
            // Unreadable rows still count, so the next check sees the same total.
            Some((seq, id)) => Some(MessageLogCursor {
                epoch,
                seq,
                id,
                rows: sqlx::query_scalar(
                    "SELECT COUNT(*) FROM messages WHERE frame_id=? AND epoch=? AND seq<=?",
                )
                .bind(frame_id)
                .bind(epoch)
                .bind(seq)
                .fetch_one(&mut *tx)
                .await?,
            }),
            None => resume.cloned(),
        };
        tx.rollback().await?;
        Ok(MessageLogDelta {
            reset: resume.is_none(),
            messages,
            cursor: next,
        })
    }

    /// Load at most `turn_limit` complete user turns before `before_seq`.
    ///
    /// The slice starts at a user message (or the first saved message on the
    /// oldest page), so a tool call and its result are never split across pages.
    pub async fn load_session_transcript_page(
        &self,
        frame_id: &str,
        before_seq: Option<i64>,
        turn_limit: usize,
    ) -> Result<SessionTranscriptPage> {
        Ok(self
            .load_session_transcript_page_with_outline(
                frame_id,
                before_seq,
                turn_limit,
                TranscriptPageBudget::UNBOUNDED,
            )
            .await?
            .0)
    }

    /// `load_session_transcript_page` for an interactive view: the page stops
    /// growing once another turn would exceed `budget` (it always holds at
    /// least one turn, and `next_before_seq` continues from where it stopped),
    /// and the full visual outline the page was aligned against comes back
    /// with it, so the caller does not scan the event log a second time.
    pub async fn load_session_transcript_page_with_outline(
        &self,
        frame_id: &str,
        before_seq: Option<i64>,
        turn_limit: usize,
        budget: TranscriptPageBudget,
    ) -> Result<(SessionTranscriptPage, Vec<wisp_dto::SessionOutlineItem>)> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_session_transcript_page_with_outline(
                frame_id, before_seq, turn_limit, budget,
            ))
            .await;
        }
        let limit = turn_limit.max(1);
        let mut timings = TranscriptPageTimings::default();
        let mut lap = std::time::Instant::now();
        // Paging walks the live log: compaction copies (checkpoint, retained
        // tail) have no visual events of their own and would otherwise count
        // as extra user turns and push the page window past the last boundary.
        let user_rows = sqlx::query(&format!(
            "SELECT seq FROM messages m WHERE m.frame_id=? AND role='user' AND {LIVE_LOG_ROWS} \
             AND (? IS NULL OR seq < ?) ORDER BY seq DESC LIMIT ?"
        ))
        .bind(frame_id)
        .bind(before_seq)
        .bind(before_seq)
        .bind((limit + 1) as i64)
        .fetch_all(&self.pool)
        .await?;
        let user_seqs = user_rows
            .into_iter()
            .map(|row| row.try_get::<i64, _>("seq"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut has_more = user_seqs.len() > limit;
        let mut selected = &user_seqs[..user_seqs.len().min(limit)];
        // Visual indices must use the same history as the outline. Model
        // sequence numbers are reused after compaction, while event sequence
        // numbers remain monotonic.
        timings.turns_ms = lap_ms(&mut lap);
        let index = self.session_event_index(frame_id).await?;
        timings.outline_messages_ms = index.outline_messages_ms;
        timings.outline_events_ms = index.outline_events_ms;
        lap = std::time::Instant::now();
        let end_event_seq = before_seq.map_or(i64::MAX, |before| index.boundary_before(before));
        if budget != TranscriptPageBudget::UNBOUNDED && selected.len() > 1 {
            let keep = self
                .transcript_turns_within_budget(
                    frame_id,
                    before_seq,
                    selected,
                    &index,
                    end_event_seq,
                    budget,
                )
                .await?;
            if keep < selected.len() {
                selected = &selected[..keep];
                has_more = true;
            }
        }
        let oldest_available: Option<i64> = sqlx::query_scalar(&format!(
            "SELECT MIN(seq) FROM messages m WHERE m.frame_id=? AND {LIVE_LOG_ROWS} \
             AND (? IS NULL OR seq < ?)"
        ))
        .bind(frame_id)
        .bind(before_seq)
        .bind(before_seq)
        .fetch_one(&self.pool)
        .await?;
        let start_seq = if has_more {
            *selected
                .last()
                .expect("a page with older turns is non-empty")
        } else {
            oldest_available.unwrap_or(0)
        };
        let next_before_seq = has_more.then_some(start_seq);
        timings.turns_ms += lap_ms(&mut lap);

        let rows = sqlx::query(&format!(
            "SELECT seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name \
             FROM messages m WHERE m.frame_id=? AND {LIVE_LOG_ROWS} \
             AND seq>=? AND (? IS NULL OR seq < ?) ORDER BY seq"
        ))
        .bind(frame_id)
        .bind(start_seq)
        .bind(before_seq)
        .bind(before_seq)
        .fetch_all(&self.pool)
        .await?;
        let mut messages = Vec::with_capacity(rows.len());
        for row in rows {
            let seq: i64 = row.try_get("seq")?;
            let role: String = row.try_get("role")?;
            let content_json: String = row.try_get("content")?;
            let content: wisp_llm::Content =
                serde_json::from_str(&content_json).unwrap_or(wisp_llm::Content::text(""));
            let tool_calls_json: Option<String> = row.try_get("tool_calls")?;
            messages.push((
                seq,
                Message {
                    role: parse_role(&role),
                    content,
                    tool_calls: tool_calls_json
                        .and_then(|value| serde_json::from_str(&value).ok())
                        .unwrap_or_default(),
                    tool_call_id: row.try_get("tool_call_id")?,
                    tool_name: row.try_get("tool_name")?,
                    reasoning: row.try_get("reasoning")?,
                    ts: row.try_get("ts")?,
                    model_name: row.try_get("model_name")?,
                },
            ));
        }

        timings.messages_ms = lap_ms(&mut lap);

        let latest_seq = self.max_message_seq(frame_id).await?;

        let start_event_seq = index.boundary_before(start_seq);
        // Include any legacy message-only prefix.
        let outline = &index.outline;
        let user_offset = outline
            .iter()
            .filter(|(event_seq, item)| {
                event_seq.map_or_else(
                    || item.seq.is_some_and(|seq| seq < start_seq),
                    |seq| seq <= start_event_seq,
                )
            })
            .count();
        let event_message_prefix_len = outline.iter().any(|(seq, _)| seq.is_some()).then(|| {
            let legacy_seqs = outline
                .iter()
                .filter(|(seq, _)| seq.is_none())
                .filter_map(|(_, item)| item.seq)
                .collect::<HashSet<_>>();
            if legacy_seqs.is_empty() {
                return 0;
            }
            messages
                .iter()
                .take_while(|(seq, message)| {
                    message.role != wisp_llm::Role::User || legacy_seqs.contains(seq)
                })
                .count()
        });
        timings.extras_ms = lap_ms(&mut lap);
        let event_rows = sqlx::query(
            "WITH page_events AS (\
                 SELECT seq,event_json,json_extract(event_json,'$.kind') AS kind \
                 FROM session_ui_events WHERE frame_id=? AND seq>? AND seq<=? \
                 AND json_extract(event_json,'$.kind')<>'ToolPresentation'\
             ), grouped_events AS (\
                 SELECT *,SUM(CASE WHEN kind IN ('ToolCall','User') THEN 1 ELSE 0 END) \
                     OVER (ORDER BY seq) AS stdout_group \
                 FROM page_events\
             ), budgeted_events AS (\
                 SELECT *,COALESCE(SUM(CASE WHEN kind='Stdout' \
                         THEN length(json_extract(event_json,'$.chunk')) ELSE 0 END) \
                     OVER (PARTITION BY stdout_group ORDER BY seq \
                           ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING),0) AS stdout_before \
                 FROM grouped_events\
             ) \
             SELECT CASE WHEN kind='Stdout' THEN json_set(\
                         event_json,'$.chunk',substr(json_extract(event_json,'$.chunk'),1,? - stdout_before)\
                     ) ELSE event_json END AS event_json \
             FROM budgeted_events \
             WHERE kind<>'Stdout' OR stdout_before<? ORDER BY seq",
        )
        .bind(frame_id)
        .bind(start_event_seq)
        .bind(end_event_seq)
        .bind(SESSION_UI_STDOUT_REPLAY_MAX_CHARS as i64)
        .bind(SESSION_UI_STDOUT_REPLAY_MAX_CHARS as i64)
        .fetch_all(&self.pool)
        .await?;
        let ui_events = event_rows
            .into_iter()
            .map(|row| row.try_get("event_json").map_err(Into::into))
            .collect::<Result<Vec<_>>>()?;
        timings.events_ms = lap_ms(&mut lap);

        let review_rows = sqlx::query(
            "SELECT message_seq,report_json FROM session_reviews WHERE frame_id=? \
             AND message_seq>=? AND (? IS NULL OR message_seq < ?) \
             ORDER BY message_seq,created_at",
        )
        .bind(frame_id)
        .bind(start_seq)
        .bind(before_seq)
        .bind(before_seq)
        .fetch_all(&self.pool)
        .await?;
        let reviews = review_rows
            .into_iter()
            .map(|row| Ok((row.try_get("message_seq")?, row.try_get("report_json")?)))
            .collect::<Result<Vec<_>>>()?;
        let resources = self
            .list_message_resource_links(frame_id, start_seq, before_seq)
            .await?;
        let merge_rows = sqlx::query(
            "SELECT merge.summary_message_seq,merge.branch_frame_id,merge.checkpoint_user_index, \
             merge.checkpoint_kind,message.content AS summary_content,branch.title, \
             (SELECT content FROM messages m WHERE m.frame_id=branch.id AND m.role='user' \
              ORDER BY m.seq LIMIT 1) AS first_user \
             FROM session_branch_merges merge JOIN frames branch ON branch.id=merge.branch_frame_id \
             JOIN messages message ON message.frame_id=merge.source_frame_id \
               AND message.seq=merge.summary_message_seq \
             WHERE merge.source_frame_id=? AND merge.summary_message_seq>=? \
               AND (? IS NULL OR merge.summary_message_seq < ?) \
             ORDER BY merge.summary_message_seq",
        )
        .bind(frame_id)
        .bind(start_seq)
        .bind(before_seq)
        .bind(before_seq)
        .fetch_all(&self.pool)
        .await?;
        let branch_merges = merge_rows
            .into_iter()
            .map(|row| {
                let title =
                    session_display_title(row.try_get("title")?, row.try_get("first_user")?);
                Ok(SessionBranchMergeCard {
                    summary_message_seq: row.try_get("summary_message_seq")?,
                    branch_session_id: row.try_get("branch_frame_id")?,
                    branch_title: title.strip_prefix("Branch: ").unwrap_or(&title).to_string(),
                    checkpoint_user_index: usize::try_from(
                        row.try_get::<i64, _>("checkpoint_user_index")?,
                    )?,
                    checkpoint_kind: row.try_get("checkpoint_kind")?,
                    summary: row
                        .try_get::<String, _>("summary_content")
                        .ok()
                        .and_then(|content| {
                            serde_json::from_str::<wisp_llm::Content>(&content).ok()
                        })
                        .map(|content| content.as_text())
                        .unwrap_or_default(),
                })
            })
            .collect::<Result<Vec<_>>>()?;

        timings.extras_ms += lap_ms(&mut lap);
        Ok((
            SessionTranscriptPage {
                messages,
                branch_merges,
                reviews,
                ui_events,
                resources,
                next_before_seq,
                user_offset,
                latest_seq,
                event_message_prefix_len,
                timings,
            },
            index.outline.into_iter().map(|(_, item)| item).collect(),
        ))
    }

    /// How many of `selected` (newest first) fit in `budget`. Weight only
    /// grows towards older turns, so this stops at the first one that does
    /// not fit; the newest turn always stays, however heavy.
    async fn transcript_turns_within_budget(
        &self,
        frame_id: &str,
        before_seq: Option<i64>,
        selected: &[i64],
        index: &SessionEventIndex,
        end_event_seq: i64,
        budget: TranscriptPageBudget,
    ) -> Result<usize> {
        let last_event_seq: i64 = if end_event_seq == i64::MAX {
            sqlx::query_scalar(
                "SELECT COALESCE(MAX(seq),0) FROM session_ui_events WHERE frame_id=?",
            )
            .bind(frame_id)
            .fetch_one(&self.pool)
            .await?
        } else {
            end_event_seq
        };
        let oldest = *selected.last().expect("a budgeted page has turns");
        let message_seqs: Vec<i64> = sqlx::query_scalar(&format!(
            "SELECT seq FROM messages m WHERE m.frame_id=? AND {LIVE_LOG_ROWS} \
             AND seq>=? AND (? IS NULL OR seq < ?) ORDER BY seq"
        ))
        .bind(frame_id)
        .bind(oldest)
        .bind(before_seq)
        .bind(before_seq)
        .fetch_all(&self.pool)
        .await?;
        let mut keep = 1;
        for (position, start) in selected.iter().enumerate().skip(1) {
            let events = last_event_seq.saturating_sub(index.boundary_before(*start));
            let messages = message_seqs.len() - message_seqs.partition_point(|seq| seq < start);
            if usize::try_from(events).unwrap_or(0) > budget.max_events
                || messages > budget.max_messages
            {
                break;
            }
            keep = position + 1;
        }
        Ok(keep)
    }

    /// Keep a report with a conversation, after the message at `message_seq`.
    /// Writing the same `id` again replaces the report and moves it there.
    pub async fn upsert_session_review(
        &self,
        frame_id: &str,
        id: &str,
        message_seq: i64,
        report_json: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.upsert_session_review(frame_id, id, message_seq, report_json))
                .await;
        }
        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO session_reviews(id,frame_id,message_seq,report_json,created_at,updated_at) \
             VALUES(?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET \
             report_json=excluded.report_json,message_seq=excluded.message_seq,\
             updated_at=excluded.updated_at",
        )
        .bind(id)
        .bind(frame_id)
        .bind(message_seq)
        .bind(report_json)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn append_session_ui_event(
        &self,
        frame_id: &str,
        seq: i64,
        event_json: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.append_session_ui_event(frame_id, seq, event_json)).await;
        }
        // Unix epoch milliseconds; ui events join against second-granularity
        // message timestamps, so the trajectory view needs finer resolution.
        let created_at = chrono::Utc::now().timestamp_millis();
        sqlx::query(
            "INSERT INTO session_ui_events(frame_id,seq,event_json,created_at) VALUES(?,?,?,?)",
        )
        .bind(frame_id)
        .bind(seq)
        .bind(event_json)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Append a drained batch of UI events as consecutive rows
    /// `first_seq..first_seq + events_json.len()` inside one transaction.
    ///
    /// Project databases use the rollback journal, where every autocommit
    /// `INSERT` is its own fsync; a streaming turn that persisted each event
    /// on its own paid one commit per event (#1690 W6.1). The batch commits
    /// once, and either every row lands or none does, so a failed batch never
    /// leaves a hole for later rows to be written past. An empty batch is a
    /// no-op that touches no database.
    pub async fn append_session_ui_events(
        &self,
        frame_id: &str,
        first_seq: i64,
        events_json: &[String],
    ) -> Result<()> {
        if events_json.is_empty() {
            return Ok(());
        }
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.append_session_ui_events(frame_id, first_seq, events_json))
                .await;
        }
        // One stamp per batch: the rows were buffered together, and the
        // single-row path already stamps write time rather than arrival time.
        let created_at = chrono::Utc::now().timestamp_millis();
        let mut tx = self.begin_write().await?;
        for (offset, event_json) in events_json.iter().enumerate() {
            sqlx::query(
                "INSERT INTO session_ui_events(frame_id,seq,event_json,created_at) VALUES(?,?,?,?)",
            )
            .bind(frame_id)
            .bind(first_seq + offset as i64)
            .bind(event_json)
            .bind(created_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn load_session_ui_events(&self, frame_id: &str) -> Result<Vec<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_session_ui_events(frame_id)).await;
        }
        let rows =
            sqlx::query("SELECT event_json FROM session_ui_events WHERE frame_id=? ORDER BY seq")
                .bind(frame_id)
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|row| row.try_get("event_json").map_err(Into::into))
            .collect()
    }

    /// Full visual outline, independent of the compacted model context.
    pub async fn load_session_outline(
        &self,
        frame_id: &str,
    ) -> Result<Vec<wisp_dto::SessionOutlineItem>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_session_outline(frame_id)).await;
        }
        Ok(self
            .session_event_index(frame_id)
            .await?
            .outline
            .into_iter()
            .map(|(_, item)| item)
            .collect())
    }

    /// A conversation's user turns and message boundaries, and with `replies`
    /// the times its reply text was shown, in event order.
    ///
    /// Three reads, one per kind, so each can use its partial index (see
    /// `0072_session_event_kind_indexes.sql`): a single `kind IN (...)` read
    /// has to walk every event of the conversation. The boundary and reply
    /// reads are answered from their indexes alone. Each predicate must keep
    /// the kind as a literal, written exactly as in the index.
    pub(crate) async fn turn_events(
        &self,
        frame_id: &str,
        replies: bool,
    ) -> Result<Vec<(i64, TurnEvent)>> {
        let mut events = Vec::new();
        let users = sqlx::query(TURN_USERS_SQL)
            .bind(frame_id)
            .fetch_all(&self.pool)
            .await?;
        for row in users {
            events.push((
                row.try_get("seq")?,
                TurnEvent::User {
                    created_at: row.try_get("created_at")?,
                    text: row.try_get("text")?,
                },
            ));
        }
        if replies {
            let texts: Vec<(i64, Option<i64>)> = sqlx::query_as(TURN_REPLIES_SQL)
                .bind(frame_id)
                .fetch_all(&self.pool)
                .await?;
            events.extend(
                texts
                    .into_iter()
                    .map(|(seq, created_at)| (seq, TurnEvent::Text { created_at })),
            );
        }
        let boundaries: Vec<(i64, Option<i64>)> = sqlx::query_as(TURN_BOUNDARIES_SQL)
            .bind(frame_id)
            .fetch_all(&self.pool)
            .await?;
        events.extend(
            boundaries
                .into_iter()
                .map(|(seq, message_seq)| (seq, TurnEvent::Boundary { message_seq })),
        );
        // Each read is ordered; event sequences are unique within a frame.
        events.sort_unstable_by_key(|(seq, _)| *seq);
        Ok(events)
    }

    /// The private event sequence anchors offsets; it must never be passed to
    /// the public message-sequence paging cursor. Event-backed entries expose
    /// no cursor: navigation walks pages until it finds their visual index.
    ///
    /// Message boundaries are collected in the same pass. Every `json_extract`
    /// over this table parses whole event rows, so the page reader must not
    /// scan a long session's event log once per question it asks of it.
    async fn session_event_index(&self, frame_id: &str) -> Result<SessionEventIndex> {
        let mut lap = std::time::Instant::now();
        let current = self.load_session_user_messages(frame_id).await?;
        let outline_messages_ms = lap_ms(&mut lap);
        let events = self.turn_events(frame_id, true).await?;
        let mut records = Vec::<(Option<i64>, wisp_dto::SessionOutlineItem)>::new();
        let mut pending_user = false;
        let mut first_boundary = None;
        let mut boundaries = Vec::new();
        let seconds = |created_at: Option<i64>| created_at.filter(|ts| *ts > 0).map(|ts| ts / 1000);
        for (seq, event) in events {
            match event {
                TurnEvent::User { created_at, text } => {
                    let Some(text) = text else {
                        continue;
                    };
                    if is_compaction_checkpoint(&text) {
                        continue;
                    }
                    records.push((
                        Some(seq),
                        wisp_dto::SessionOutlineItem {
                            user_index: records.len(),
                            seq: None,
                            text,
                            sent_at: seconds(created_at),
                            response_at: None,
                        },
                    ));
                    pending_user = true;
                }
                TurnEvent::Boundary { message_seq } => {
                    if let Some(message_seq) = message_seq {
                        boundaries.push((seq, message_seq));
                    }
                    if pending_user {
                        if records.len() == 1 {
                            first_boundary = message_seq;
                        }
                        pending_user = false;
                    }
                }
                TurnEvent::Text { created_at } => {
                    if let Some((_, item)) = records.last_mut() {
                        item.response_at = seconds(created_at).or(item.response_at);
                    }
                }
            }
        }
        // Some old sessions acquired event logging partway through. Only
        // retain a message prefix when its first event still has an exact
        // sequence/text anchor. Never guess by matching repeated text.
        let prefix_len = if records.len() > current.len() {
            // The model has already lost turns. A coincidental repeated text
            // and reused sequence must not manufacture a legacy prefix.
            0
        } else if let Some((_, first)) = records.first() {
            current
                .iter()
                .position(|(seq, text, ..)| Some(*seq) == first_boundary && text == &first.text)
                .unwrap_or(0)
        } else {
            current.len()
        };
        let mut outline = current
            .into_iter()
            .take(prefix_len)
            .enumerate()
            .map(|(user_index, (seq, text, sent_at, response_at))| {
                (
                    None,
                    wisp_dto::SessionOutlineItem {
                        user_index,
                        seq: Some(seq),
                        text,
                        sent_at: (sent_at > 0).then_some(sent_at),
                        response_at,
                    },
                )
            })
            .collect::<Vec<_>>();
        for (event_seq, mut item) in records {
            item.user_index = outline.len();
            outline.push((event_seq, item));
        }
        Ok(SessionEventIndex {
            outline,
            boundaries,
            outline_messages_ms,
            outline_events_ms: lap_ms(&mut lap),
        })
    }

    /// Load the persisted visual transcript with per-event wall-clock stamps
    /// (unix epoch milliseconds; `None` for rows written before the column
    /// existed). Used by the trajectory view, which reconstructs timing.
    pub async fn load_session_ui_events_timed(
        &self,
        frame_id: &str,
    ) -> Result<Vec<SessionUiEventRecord>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_session_ui_events_timed(frame_id)).await;
        }
        let rows = sqlx::query(
            "SELECT seq,created_at,event_json FROM session_ui_events \
             WHERE frame_id=? ORDER BY seq",
        )
        .bind(frame_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(SessionUiEventRecord {
                    seq: row.try_get("seq")?,
                    created_at: row.try_get("created_at")?,
                    event_json: row.try_get("event_json")?,
                })
            })
            .collect()
    }

    /// Freeze and load the complete visual transcript through its newest
    /// completed model-message boundary. Unlike `messages`, this event log is
    /// not rewritten by context compaction, so it remains suitable for
    /// evidence retrieval over the conversation the user can still see.
    pub async fn load_session_ui_event_snapshot(
        &self,
        frame_id: &str,
    ) -> Result<SessionUiEventSnapshot> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_session_ui_event_snapshot(frame_id)).await;
        }
        let through_event_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq),0) FROM session_ui_events WHERE frame_id=? \
             AND json_extract(event_json,'$.kind')='MessageBoundary'",
        )
        .bind(frame_id)
        .fetch_one(&self.pool)
        .await?;
        let rows = sqlx::query(
            "SELECT seq,event_json FROM session_ui_events \
             WHERE frame_id=? AND seq<=? ORDER BY seq",
        )
        .bind(frame_id)
        .bind(through_event_seq)
        .fetch_all(&self.pool)
        .await?;
        let events = rows
            .into_iter()
            .map(|row| Ok((row.try_get("seq")?, row.try_get("event_json")?)))
            .collect::<Result<Vec<_>>>()?;
        Ok(SessionUiEventSnapshot {
            through_event_seq,
            events,
        })
    }

    pub async fn load_latest_session_ui_event(
        &self,
        frame_id: &str,
        kind: &str,
    ) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_latest_session_ui_event(frame_id, kind)).await;
        }
        Ok(sqlx::query_scalar(
            "SELECT event_json FROM session_ui_events WHERE frame_id=? \
             AND json_extract(event_json,'$.kind')=? ORDER BY seq DESC LIMIT 1",
        )
        .bind(frame_id)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Retrieve one presentation family without a later swarm progress card
    /// hiding an unrelated MCP App, or vice versa.
    pub async fn load_latest_session_presentation(
        &self,
        frame_id: &str,
        presentation_kind: &str,
    ) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.load_latest_session_presentation(frame_id, presentation_kind))
                .await;
        }
        Ok(sqlx::query_scalar(LATEST_PRESENTATION_SQL)
            .bind(frame_id)
            .bind(presentation_kind)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// How the conversation's most recent turn ended: `Done`, `Error`, or
    /// `None` when no turn end was recorded.
    pub async fn last_turn_outcome(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.last_turn_outcome(frame_id)).await;
        }
        Ok(sqlx::query_scalar(
            "SELECT json_extract(event_json,'$.kind') FROM session_ui_events WHERE frame_id=? \
             AND json_extract(event_json,'$.kind') IN ('Done','Error') ORDER BY seq DESC LIMIT 1",
        )
        .bind(frame_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn next_session_ui_event_seq(&self, frame_id: &str) -> Result<i64> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.next_session_ui_event_seq(frame_id)).await;
        }
        let row: (i64,) =
            sqlx::query_as("SELECT COALESCE(MAX(seq),0)+1 FROM session_ui_events WHERE frame_id=?")
                .bind(frame_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(row.0)
    }

    /// All saved root conversations, including shelved ones, for ownership and
    /// project operations. Display surfaces should use `list_sessions_page`.
    /// Untitled unused drafts are included only while explicitly shelved.
    /// Returns `(frame_id, title, activity_at, folder_id, branched_from)`.
    pub async fn list_sessions(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String, i64, Option<String>, Option<String>)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_sessions(project_id)).await;
        }
        self.list_sessions_page_with_visibility(project_id, None, usize::MAX, None, "")
            .await
    }

    /// One stable, most-recently-active-first page for the session-history
    /// sidebar. The cursor is the final `(activity_at, frame_id)` pair from the
    /// previous page.
    pub async fn list_sessions_page(
        &self,
        project_id: &str,
        cursor: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<(String, String, i64, Option<String>, Option<String>)>> {
        self.list_sessions_page_with_visibility(project_id, cursor, limit, Some(false), "")
            .await
    }

    /// Filter before keyset pagination; None includes shelved records for export
    /// and ownership checks. Search within the shelved collection is project scoped.
    pub async fn list_sessions_page_with_visibility(
        &self,
        project_id: &str,
        cursor: Option<(i64, &str)>,
        limit: usize,
        shelved: Option<bool>,
        query: &str,
    ) -> Result<Vec<(String, String, i64, Option<String>, Option<String>)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(
                store.list_sessions_page_with_visibility(project_id, cursor, limit, shelved, query),
            )
            .await;
        }
        let cursor_ts = cursor.map(|value| value.0);
        let cursor_id = cursor.map(|value| value.1);
        let sql = format!(
            "SELECT * FROM ( \
                SELECT f.id AS id, \
                    COALESCE((SELECT MAX(NULLIF(m.ts, 0)) FROM messages m WHERE m.frame_id = f.id), f.updated_at) AS activity_at, \
                    f.title AS custom_title, f.folder_id AS folder_id, f.branched_from AS branched_from, \
                    (SELECT content FROM messages m WHERE m.frame_id = f.id AND m.role = 'user' ORDER BY m.seq ASC LIMIT 1) AS first_user \
                FROM frames f \
                WHERE f.project_id = ? AND f.parent_frame_id = f.id \
                  AND f.exploration_id IS NULL \
                  AND {listable} AND {visibility} \
                  AND (? = '' OR lower(COALESCE(f.title, '')) LIKE ? \
                    OR EXISTS(SELECT 1 FROM messages sm WHERE sm.frame_id=f.id AND lower(COALESCE(sm.content,'')) LIKE ?)) \
             ) sessions \
             WHERE (? IS NULL OR activity_at < ? OR (activity_at = ? AND id < ?)) \
             ORDER BY activity_at DESC, id DESC LIMIT ?",
            listable = match shelved {
                Some(true) => "1".into(),
                Some(false) => self.session_listable_sql().await?,
                None => format!("({} OR ({}))", self.session_listable_sql().await?, self.session_shelved_sql(Some(true)).await?),
            },
            visibility = self.session_shelved_sql(shelved).await?,
        );
        let rows = sqlx::query(&sql)
            .bind(project_id)
            .bind(query.trim())
            .bind(format!("%{}%", query.trim().to_lowercase()))
            .bind(format!("%{}%", query.trim().to_lowercase()))
            .bind(cursor_ts)
            .bind(cursor_ts)
            .bind(cursor_ts)
            .bind(cursor_id)
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
        let mut out = vec![];
        for row in rows {
            let id: String = row.try_get("id")?;
            let activity_at: i64 = row.try_get("activity_at")?;
            let folder_id: Option<String> = row.try_get("folder_id")?;
            let branched_from: Option<String> = row.try_get("branched_from")?;
            let custom_title: Option<String> = row.try_get("custom_title")?;
            let first_user: Option<String> = row.try_get("first_user")?;
            let title = session_display_title(custom_title, first_user);
            out.push((id, title, activity_at, folder_id, branched_from));
        }
        Ok(out)
    }

    /// Most recently active used conversation in a project. Named unused drafts
    /// stay out: they are listable (#888) but `resume_last_session` should not
    /// reopen a blank chat just because it was renamed last.
    pub async fn latest_used_session_id(&self, project_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.latest_used_session_id(project_id)).await;
        }
        let sql = format!(
            "SELECT f.id FROM frames f \
             WHERE f.project_id = ? AND f.parent_frame_id = f.id \
               AND f.exploration_id IS NULL \
               AND {used} ORDER BY COALESCE(\
                (SELECT MAX(NULLIF(m.ts, 0)) FROM messages m WHERE m.frame_id = f.id), \
                f.updated_at) DESC, f.id DESC LIMIT 1",
            used = format!(
                "({SESSION_HAS_USER_TURN_SQL}) AND ({})",
                self.session_shelved_sql(Some(false)).await?
            ),
        );
        Ok(sqlx::query_scalar(&sql)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Pinned root frames for a project, newest first. Returned as
    /// `(frame_id, title, activity_at, folder_id, branched_from)` like `list_sessions_page`,
    /// but unpaginated so the sidebar's "Pinned" section is complete regardless
    /// of how far the keyset history has been scrolled.
    pub async fn list_pinned_sessions(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String, i64, Option<String>, Option<String>)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_pinned_sessions(project_id)).await;
        }
        let sql = format!(
            "SELECT f.id AS id, \
                COALESCE((SELECT MAX(NULLIF(m.ts, 0)) FROM messages m WHERE m.frame_id = f.id), f.updated_at) AS activity_at, \
                f.title AS custom_title, f.folder_id AS folder_id, f.branched_from AS branched_from, \
                (SELECT content FROM messages m WHERE m.frame_id = f.id AND m.role = 'user' ORDER BY m.seq ASC LIMIT 1) AS first_user \
             FROM frames f \
             WHERE f.project_id = ? AND f.parent_frame_id = f.id AND COALESCE(f.pinned, 0) = 1 \
               AND f.exploration_id IS NULL \
               AND {listable} ORDER BY activity_at DESC, f.id DESC",
            listable = format!("({}) AND ({})", self.session_listable_sql().await?, self.session_shelved_sql(Some(false)).await?),
        );
        let rows = sqlx::query(&sql)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?;
        let mut out = vec![];
        for row in rows {
            let id: String = row.try_get("id")?;
            let activity_at: i64 = row.try_get("activity_at")?;
            let folder_id: Option<String> = row.try_get("folder_id")?;
            let branched_from: Option<String> = row.try_get("branched_from")?;
            let custom_title: Option<String> = row.try_get("custom_title")?;
            let first_user: Option<String> = row.try_get("first_user")?;
            out.push((
                id,
                session_display_title(custom_title, first_user),
                activity_at,
                folder_id,
                branched_from,
            ));
        }
        Ok(out)
    }

    /// Pin or unpin a saved conversation so it floats to the top of the sidebar.
    pub async fn set_session_pinned(
        &self,
        frame_id: &str,
        project_id: &str,
        pinned: bool,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.set_session_pinned(frame_id, project_id, pinned)).await;
        }
        let now = chrono::Utc::now().timestamp();
        let n = sqlx::query(
            "UPDATE frames SET pinned=?, updated_at=? WHERE id=? AND project_id=? AND parent_frame_id=id",
        )
        .bind(pinned as i64)
        .bind(now)
        .bind(frame_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        if n.rows_affected() == 0 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    /// Delete a saved conversation (root frame) and all of its messages/artifacts.
    pub async fn delete_session(&self, frame_id: &str, project_id: &str) -> Result<()> {
        self.delete_session_impl(frame_id, project_id, None).await
    }

    pub(super) async fn delete_session_impl(
        &self,
        frame_id: &str,
        project_id: &str,
        artifacts: Option<&super::session_artifacts::ArtifactPlan>,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.delete_session_impl(frame_id, project_id, artifacts)).await;
        }
        self.require_unarchived_session(frame_id).await?;
        let exists: Option<(String,)> = sqlx::query_as(
            "SELECT id FROM frames WHERE id=? AND project_id=? AND parent_frame_id=id",
        )
        .bind(frame_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        if exists.is_none() {
            anyhow::bail!("Session not found");
        }
        if self
            .session_has_conversation_branches(frame_id, project_id)
            .await?
        {
            anyhow::bail!("session_has_branches: delete its branches before deleting main");
        }
        let owns_current_exploration: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM explorations exploration \
             JOIN exploration_checkpoints checkpoint ON checkpoint.id=exploration.checkpoint_id \
             JOIN exploration_families family ON family.id=checkpoint.family_id \
             WHERE checkpoint.project_id=? AND checkpoint.source_frame_id=? \
               AND checkpoint.source_frame_id=family.mainline_frame_id \
               AND checkpoint.source_family_generation=family.generation)",
        )
        .bind(project_id)
        .bind(frame_id)
        .fetch_one(&self.pool)
        .await?;
        if owns_current_exploration {
            anyhow::bail!(
                "exploration_mainline_frozen: abandon or select an exploration before deleting main"
            );
        }
        let mut tx = self.begin_write().await?;
        delete_session_rows(&mut tx, frame_id, artifacts).await?;
        if artifacts.is_some() {
            self.bump_state_generation_in_tx(&mut tx, &crate::StateScope::mainline(project_id))
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Copy the user-visible transcript into another project. Workspace files,
    /// artifacts, runs, external-agent bindings, and provider turn IDs stay in
    /// the source project. The copy resumes as a fresh local conversation; an
    /// empty draft retains its not-yet-connected ACP profile choice.
    pub async fn copy_session_to_project(
        &self,
        frame_id: &str,
        source_project_id: &str,
        target_project_id: &str,
        new_frame_id: &str,
    ) -> Result<()> {
        self.transfer_session_to_project(
            frame_id,
            source_project_id,
            target_project_id,
            new_frame_id,
            false,
            None,
        )
        .await
    }

    /// Move a transcript to another project atomically. Project workspace files
    /// remain on disk in the source workspace; only conversation-owned database
    /// rows are removed after the target transcript has been created.
    pub async fn move_session_to_project(
        &self,
        frame_id: &str,
        source_project_id: &str,
        target_project_id: &str,
        new_frame_id: &str,
    ) -> Result<()> {
        self.transfer_session_to_project(
            frame_id,
            source_project_id,
            target_project_id,
            new_frame_id,
            true,
            None,
        )
        .await
    }

    pub(super) async fn transfer_session_to_project(
        &self,
        frame_id: &str,
        source_project_id: &str,
        target_project_id: &str,
        new_frame_id: &str,
        remove_source: bool,
        artifacts: Option<&super::session_artifacts::ArtifactTransfer>,
    ) -> Result<()> {
        if self.registry.is_some() && self.project_scope.is_none() {
            let source = self.route_project(source_project_id).await?;
            let target = self.route_project(target_project_id).await?;
            if source.is_some() || target.is_some() {
                let legacy = || Store {
                    pool: self.pool.clone(),
                    registry: None,
                    project_scope: None,
                };
                return Box::pin(
                    source
                        .unwrap_or_else(legacy)
                        .transfer_session_between_stores(
                            &target.unwrap_or_else(legacy),
                            frame_id,
                            source_project_id,
                            target_project_id,
                            new_frame_id,
                            remove_source,
                            artifacts,
                        ),
                )
                .await;
            }
        }
        if source_project_id == target_project_id {
            anyhow::bail!("Source and target projects must be different");
        }
        if new_frame_id.trim().is_empty() {
            anyhow::bail!("New session id cannot be empty");
        }

        if remove_source {
            self.require_unarchived_session(frame_id).await?;
            if self
                .session_has_conversation_branches(frame_id, source_project_id)
                .await?
            {
                anyhow::bail!("session_has_branches: delete its branches before moving main");
            }
            let owns_current_exploration: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM explorations exploration \
                 JOIN exploration_checkpoints checkpoint ON checkpoint.id=exploration.checkpoint_id \
                 JOIN exploration_families family ON family.id=checkpoint.family_id \
                 WHERE checkpoint.project_id=? AND checkpoint.source_frame_id=? \
                   AND checkpoint.source_frame_id=family.mainline_frame_id \
                   AND checkpoint.source_family_generation=family.generation)",
            )
            .bind(source_project_id)
            .bind(frame_id)
            .fetch_one(&self.pool)
            .await?;
            if owns_current_exploration {
                anyhow::bail!(
                    "exploration_mainline_frozen: abandon or select an exploration before moving main"
                );
            }
        }

        let mut tx = self.begin_write().await?;
        let target_exists: Option<(String,)> = sqlx::query_as("SELECT id FROM projects WHERE id=?")
            .bind(target_project_id)
            .fetch_optional(&mut *tx)
            .await?;
        if target_exists.is_none() {
            anyhow::bail!("Target project not found");
        }

        let source = sqlx::query(
            "SELECT agent_name,status,model,reasoning_effort,service_tier,acp_agent_selection,input_tokens,output_tokens,completed_at,title,head_epoch,context_epoch_high_water \
             FROM frames WHERE id=? AND project_id=? AND parent_frame_id=id",
        )
        .bind(frame_id)
        .bind(source_project_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Session not found"))?;

        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO frames(\
                id,parent_frame_id,root_frame_id,agent_name,status,project_id,folder_id,model,reasoning_effort,service_tier,acp_agent_selection,\
                input_tokens,output_tokens,created_at,updated_at,completed_at,title,head_epoch,context_epoch_high_water\
             ) VALUES(?,?,?,?,?,?,NULL,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(new_frame_id)
        .bind(new_frame_id)
        .bind(new_frame_id)
        .bind(source.try_get::<String, _>("agent_name")?)
        .bind(source.try_get::<String, _>("status")?)
        .bind(target_project_id)
        .bind(source.try_get::<Option<String>, _>("model")?)
        .bind(source.try_get::<Option<String>, _>("reasoning_effort")?)
        .bind(source.try_get::<Option<String>, _>("service_tier")?)
        .bind(source.try_get::<Option<String>, _>("acp_agent_selection")?)
        .bind(source.try_get::<Option<i64>, _>("input_tokens")?)
        .bind(source.try_get::<Option<i64>, _>("output_tokens")?)
        .bind(now)
        .bind(now)
        .bind(source.try_get::<Option<i64>, _>("completed_at")?)
        .bind(source.try_get::<Option<String>, _>("title")?)
        .bind(source.try_get::<i64, _>("head_epoch")?)
        .bind(source.try_get::<i64, _>("context_epoch_high_water")?)
        .execute(&mut *tx)
        .await?;

        // Every epoch moves with the conversation so frozen history stays
        // rewindable in the target project.
        sqlx::query(
            "INSERT INTO messages(\
                id,frame_id,seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name,epoch\
             ) SELECT lower(hex(randomblob(16))),?,seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name,epoch \
             FROM messages WHERE frame_id=? ORDER BY seq",
        )
        .bind(new_frame_id)
        .bind(frame_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO context_epochs(frame_id,epoch,parent_epoch,strategy,kind,before_tokens,\
                after_tokens,first_seq,initial_head_seq,checkpoint_seq,first_kept_seq,archive_ref,\
                ui_event_seq,created_at) \
             SELECT ?,epoch,parent_epoch,strategy,kind,before_tokens,after_tokens,first_seq,\
                initial_head_seq,checkpoint_seq,first_kept_seq,archive_ref,ui_event_seq,created_at \
             FROM context_epochs WHERE frame_id=?",
        )
        .bind(new_frame_id)
        .bind(frame_id)
        .execute(&mut *tx)
        .await?;

        let reviews = sqlx::query(
            "SELECT message_seq,report_json,created_at,updated_at \
             FROM session_reviews WHERE frame_id=? ORDER BY message_seq,created_at",
        )
        .bind(frame_id)
        .fetch_all(&mut *tx)
        .await?;
        for review in reviews {
            sqlx::query(
                "INSERT INTO session_reviews(\
                    id,frame_id,message_seq,report_json,created_at,updated_at\
                 ) VALUES(?,?,?,?,?,?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(new_frame_id)
            .bind(review.try_get::<i64, _>("message_seq")?)
            .bind(review.try_get::<String, _>("report_json")?)
            .bind(review.try_get::<i64, _>("created_at")?)
            .bind(review.try_get::<i64, _>("updated_at")?)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO session_ui_events(frame_id,seq,event_json) \
             SELECT ?,seq,json_set(event_json,'$.frame_id',?) \
             FROM session_ui_events WHERE frame_id=? ORDER BY seq",
        )
        .bind(new_frame_id)
        .bind(new_frame_id)
        .bind(frame_id)
        .execute(&mut *tx)
        .await?;

        if let Some(artifacts) = artifacts {
            artifacts
                .insert(&mut tx, target_project_id, new_frame_id)
                .await?;
            self.bump_state_generation_in_tx(
                &mut tx,
                &crate::StateScope::mainline(target_project_id),
            )
            .await?;
            self.bump_state_generation_in_tx(
                &mut tx,
                &crate::StateScope::mainline(source_project_id),
            )
            .await?;
        }
        if remove_source {
            delete_session_rows(&mut tx, frame_id, artifacts.map(|a| &a.plan)).await?;
        }
        sqlx::query("UPDATE projects SET updated_at=? WHERE id IN (?,?)")
            .bind(now)
            .bind(source_project_id)
            .bind(target_project_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn transfer_session_between_stores(
        &self,
        target: &Store,
        frame_id: &str,
        source_project_id: &str,
        target_project_id: &str,
        new_frame_id: &str,
        remove_source: bool,
        artifacts: Option<&super::session_artifacts::ArtifactTransfer>,
    ) -> Result<()> {
        if source_project_id == target_project_id {
            anyhow::bail!("Source and target projects must be different");
        }
        if new_frame_id.trim().is_empty() {
            anyhow::bail!("New session id cannot be empty");
        }

        if remove_source {
            self.require_unarchived_session(frame_id).await?;
            if self
                .session_has_conversation_branches(frame_id, source_project_id)
                .await?
            {
                anyhow::bail!("session_has_branches: delete its branches before moving main");
            }
            let owns_current_exploration: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM explorations exploration \
                 JOIN exploration_checkpoints checkpoint ON checkpoint.id=exploration.checkpoint_id \
                 JOIN exploration_families family ON family.id=checkpoint.family_id \
                 WHERE checkpoint.project_id=? AND checkpoint.source_frame_id=? \
                   AND checkpoint.source_frame_id=family.mainline_frame_id \
                   AND checkpoint.source_family_generation=family.generation)",
            )
            .bind(source_project_id)
            .bind(frame_id)
            .fetch_one(&self.pool)
            .await?;
            if owns_current_exploration {
                anyhow::bail!(
                    "exploration_mainline_frozen: abandon or select an exploration before moving main"
                );
            }
        }

        let mut source_tx = self.begin_write().await?;
        let mut tx = target.begin_write().await?;
        let target_exists: Option<(String,)> = sqlx::query_as("SELECT id FROM projects WHERE id=?")
            .bind(target_project_id)
            .fetch_optional(&mut *tx)
            .await?;
        if target_exists.is_none() {
            anyhow::bail!("Target project not found");
        }

        let source = sqlx::query(
            "SELECT agent_name,status,model,reasoning_effort,service_tier,acp_agent_selection,input_tokens,output_tokens,completed_at,title,head_epoch,context_epoch_high_water \
             FROM frames WHERE id=? AND project_id=? AND parent_frame_id=id",
        )
        .bind(frame_id)
        .bind(source_project_id)
        .fetch_optional(&mut *source_tx)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Session not found"))?;

        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO frames(\
                id,parent_frame_id,root_frame_id,agent_name,status,project_id,folder_id,model,reasoning_effort,service_tier,acp_agent_selection,\
                input_tokens,output_tokens,created_at,updated_at,completed_at,title,head_epoch,context_epoch_high_water\
             ) VALUES(?,?,?,?,?,?,NULL,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(new_frame_id)
        .bind(new_frame_id)
        .bind(new_frame_id)
        .bind(source.try_get::<String, _>("agent_name")?)
        .bind(source.try_get::<String, _>("status")?)
        .bind(target_project_id)
        .bind(source.try_get::<Option<String>, _>("model")?)
        .bind(source.try_get::<Option<String>, _>("reasoning_effort")?)
        .bind(source.try_get::<Option<String>, _>("service_tier")?)
        .bind(source.try_get::<Option<String>, _>("acp_agent_selection")?)
        .bind(source.try_get::<Option<i64>, _>("input_tokens")?)
        .bind(source.try_get::<Option<i64>, _>("output_tokens")?)
        .bind(now)
        .bind(now)
        .bind(source.try_get::<Option<i64>, _>("completed_at")?)
        .bind(source.try_get::<Option<String>, _>("title")?)
        .bind(source.try_get::<i64, _>("head_epoch")?)
        .bind(source.try_get::<i64, _>("context_epoch_high_water")?)
        .execute(&mut *tx)
        .await?;

        // Every epoch moves with the conversation so frozen history stays
        // rewindable in the target project.
        let rows = sqlx::query(
            "SELECT lower(hex(randomblob(16))) AS id,? AS frame_id,seq,role,content,tool_calls,tool_call_id,tool_name,reasoning,ts,model_name,epoch \
             FROM messages WHERE frame_id=? ORDER BY seq",
        )
        .bind(new_frame_id)
        .bind(frame_id)
        .fetch_all(&mut *source_tx)
        .await?;
        super::project_storage::insert_rows(&mut tx, "messages", rows).await?;
        let rows = sqlx::query(
            "SELECT ? AS frame_id,epoch,parent_epoch,strategy,kind,before_tokens,after_tokens,first_seq,\
                initial_head_seq,checkpoint_seq,first_kept_seq,archive_ref,ui_event_seq,created_at \
             FROM context_epochs WHERE frame_id=?",
        )
        .bind(new_frame_id)
        .bind(frame_id)
        .fetch_all(&mut *source_tx)
        .await?;
        super::project_storage::insert_rows(&mut tx, "context_epochs", rows).await?;

        let reviews = sqlx::query(
            "SELECT message_seq,report_json,created_at,updated_at \
             FROM session_reviews WHERE frame_id=? ORDER BY message_seq,created_at",
        )
        .bind(frame_id)
        .fetch_all(&mut *source_tx)
        .await?;
        for review in reviews {
            sqlx::query(
                "INSERT INTO session_reviews(\
                    id,frame_id,message_seq,report_json,created_at,updated_at\
                 ) VALUES(?,?,?,?,?,?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(new_frame_id)
            .bind(review.try_get::<i64, _>("message_seq")?)
            .bind(review.try_get::<String, _>("report_json")?)
            .bind(review.try_get::<i64, _>("created_at")?)
            .bind(review.try_get::<i64, _>("updated_at")?)
            .execute(&mut *tx)
            .await?;
        }
        let rows = sqlx::query(
            "SELECT ? AS frame_id,seq,json_set(event_json,'$.frame_id',?) AS event_json \
             FROM session_ui_events WHERE frame_id=? ORDER BY seq",
        )
        .bind(new_frame_id)
        .bind(new_frame_id)
        .bind(frame_id)
        .fetch_all(&mut *source_tx)
        .await?;
        super::project_storage::insert_rows(&mut tx, "session_ui_events", rows).await?;

        sqlx::query("UPDATE projects SET updated_at=? WHERE id IN (?,?)")
            .bind(now)
            .bind(source_project_id)
            .bind(target_project_id)
            .execute(&mut *tx)
            .await?;
        if let Some(artifacts) = artifacts {
            artifacts
                .insert(&mut tx, target_project_id, new_frame_id)
                .await?;
            target
                .bump_state_generation_in_tx(
                    &mut tx,
                    &crate::StateScope::mainline(target_project_id),
                )
                .await?;
            self.bump_state_generation_in_tx(
                &mut source_tx,
                &crate::StateScope::mainline(source_project_id),
            )
            .await?;
        }
        tx.commit().await?;
        let source_result: Result<()> = async {
            if remove_source {
                delete_session_rows(&mut source_tx, frame_id, artifacts.map(|a| &a.plan)).await?;
            }
            source_tx.commit().await?;
            Ok(())
        }
        .await;
        if let Err(error) = source_result {
            // With files included, compensate a committed target when the
            // source transaction fails. Its journal then restores source bytes.
            if artifacts.is_some() {
                let source_committed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM session_file_operations WHERE operation_id=? AND role='source')")
                    .bind(artifacts.and_then(|a|a.plan.operation_id.as_deref())).fetch_one(&self.pool).await?;
                if source_committed {
                    return Ok(());
                }
                target
                    .delete_session(new_frame_id, target_project_id)
                    .await
                    .map_err(|cleanup| {
                        anyhow::anyhow!("{error}; target copy {new_frame_id} retained: {cleanup}")
                    })?;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Set a custom sidebar title for a saved conversation.
    pub async fn rename_session(
        &self,
        frame_id: &str,
        project_id: &str,
        title: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.rename_session(frame_id, project_id, title)).await;
        }
        self.require_unarchived_session(frame_id).await?;
        let title = title.trim();
        if title.is_empty() {
            anyhow::bail!("Title cannot be empty");
        }
        let now = chrono::Utc::now().timestamp();
        let n = sqlx::query(
            "UPDATE frames SET title=?, updated_at=? WHERE id=? AND project_id=? AND parent_frame_id=id",
        )
        .bind(title)
        .bind(now)
        .bind(frame_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        if n.rows_affected() == 0 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    /// Display title of one conversation as the sidebar shows it: the custom
    /// title when set, else the first user message, else `None` for a frame
    /// that does not exist or has no user turn yet.
    pub async fn session_title(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.session_title(frame_id)).await;
        }
        let row = sqlx::query(
            "SELECT f.title AS custom_title, \
             (SELECT content FROM messages m WHERE m.frame_id=f.id AND m.role='user' \
              ORDER BY m.seq LIMIT 1) AS first_user \
             FROM frames f WHERE f.id=?",
        )
        .bind(frame_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let title = session_display_title(row.try_get("custom_title")?, row.try_get("first_user")?);
        Ok((!title.trim().is_empty()).then_some(title))
    }

    pub async fn list_folders(&self, project_id: &str) -> Result<Vec<(String, String, i64)>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_folders(project_id)).await;
        }
        let rows = sqlx::query(
            "SELECT id, name, created_at FROM folders WHERE project_id=? ORDER BY position ASC, created_at ASC",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get("id")?,
                    r.try_get("name")?,
                    r.try_get("created_at")?,
                ))
            })
            .collect()
    }

    pub async fn create_folder(&self, id: &str, project_id: &str, name: &str) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.create_folder(id, project_id, name)).await;
        }
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("Folder name cannot be empty");
        }
        let now = chrono::Utc::now().timestamp();
        // New folders land after every existing one, reordered or not.
        sqlx::query(
            "INSERT INTO folders(id, project_id, name, created_at, updated_at, position) \
             VALUES(?,?,?,?,?,(SELECT COALESCE(MAX(position)+1, 0) FROM folders WHERE project_id=?))",
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(now)
        .bind(now)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Persist the sidebar's folder order: `ids` lists the project's folders
    /// top to bottom. Unknown ids are ignored; folders left out keep their slot.
    pub async fn reorder_folders(&self, project_id: &str, ids: &[String]) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.reorder_folders(project_id, ids)).await;
        }
        let mut tx = self.begin_write().await?;
        for (position, id) in ids.iter().enumerate() {
            sqlx::query("UPDATE folders SET position=? WHERE id=? AND project_id=?")
                .bind(position as i64)
                .bind(id)
                .bind(project_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn rename_folder(&self, id: &str, project_id: &str, name: &str) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.rename_folder(id, project_id, name)).await;
        }
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("Folder name cannot be empty");
        }
        let now = chrono::Utc::now().timestamp();
        let n = sqlx::query("UPDATE folders SET name=?, updated_at=? WHERE id=? AND project_id=?")
            .bind(name)
            .bind(now)
            .bind(id)
            .bind(project_id)
            .execute(&self.pool)
            .await?;
        if n.rows_affected() == 0 {
            anyhow::bail!("Folder not found");
        }
        Ok(())
    }

    /// Delete a folder; sessions inside are kept (folder_id cleared).
    pub async fn delete_folder(&self, id: &str, project_id: &str) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.delete_folder(id, project_id)).await;
        }
        let mut tx = self.begin_write().await?;
        sqlx::query("UPDATE frames SET folder_id=NULL WHERE folder_id=? AND project_id=?")
            .bind(id)
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
        let n = sqlx::query("DELETE FROM folders WHERE id=? AND project_id=?")
            .bind(id)
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
        if n.rows_affected() == 0 {
            anyhow::bail!("Folder not found");
        }
        tx.commit().await?;
        Ok(())
    }

    /// Record which session a branch was forked from. Purely a display link for
    /// the sidebar's nesting until an explicit branch action is requested.
    pub async fn set_session_branched_from(&self, frame_id: &str, source_id: &str) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.set_session_branched_from(frame_id, source_id)).await;
        }
        sqlx::query("UPDATE frames SET branched_from=? WHERE id=?")
            .bind(source_id)
            .bind(frame_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Mark a conversation as a subagent of `parent_id` (#1061): that
    /// conversation's agent started it and is the only one that instructs it.
    pub async fn set_session_dispatched_from(&self, frame_id: &str, parent_id: &str) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.set_session_dispatched_from(frame_id, parent_id)).await;
        }
        sqlx::query(
            "UPDATE frames SET dispatched_from=?, \
             folder_id=(SELECT parent.folder_id FROM frames parent \
                        WHERE parent.id=? AND parent.project_id=frames.project_id) WHERE id=?",
        )
        .bind(parent_id)
        .bind(parent_id)
        .bind(frame_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The conversation whose agent started this subagent conversation.
    pub async fn session_dispatched_from(&self, frame_id: &str) -> Result<Option<String>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.session_dispatched_from(frame_id)).await;
        }
        Ok(
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT dispatched_from FROM frames WHERE id=?",
            )
            .bind(frame_id)
            .fetch_optional(&self.pool)
            .await?
            .flatten(),
        )
    }

    /// `subagent → parent` for every subagent conversation in a project.
    pub async fn list_dispatched_sessions(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, String>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_dispatched_sessions(project_id)).await;
        }
        Ok(sqlx::query_as::<_, (String, String)>(
            "SELECT id,dispatched_from FROM frames WHERE project_id=? AND dispatched_from IS NOT NULL",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect())
    }

    /// Mark a branch created by the current checkpoint-aware flow, inheriting
    /// its source's folder so the sidebar can nest it beneath that source.
    /// Legacy rows with only `branched_from` deliberately do not participate.
    pub async fn set_session_branch_point(
        &self,
        frame_id: &str,
        source_id: &str,
        checkpoint_user_index: usize,
        checkpoint_kind: &str,
    ) -> Result<()> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.set_session_branch_point(
                frame_id,
                source_id,
                checkpoint_user_index,
                checkpoint_kind,
            ))
            .await;
        }
        if !matches!(checkpoint_kind, "before_user" | "after_response") {
            anyhow::bail!("Invalid conversation branch checkpoint kind");
        }
        sqlx::query(
            "UPDATE frames SET branched_from=?,branch_point_user_index=?,branch_point_kind=?, \
             folder_id=(SELECT source.folder_id FROM frames source \
                        WHERE source.id=? AND source.project_id=frames.project_id) \
             WHERE id=?",
        )
        .bind(source_id)
        .bind(i64::try_from(checkpoint_user_index)?)
        .bind(checkpoint_kind)
        .bind(source_id)
        .bind(frame_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_session_branches(
        &self,
        source_session_id: &str,
        project_id: &str,
    ) -> Result<Vec<SessionBranchLink>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_session_branches(source_session_id, project_id)).await;
        }
        let rows = sqlx::query(
            "SELECT f.id,f.title,f.branch_point_user_index,f.branch_point_kind, \
             merge.summary_message_seq,summary.content AS merge_summary, \
             (SELECT content FROM messages m WHERE m.frame_id=f.id AND m.role='user' \
              ORDER BY m.seq LIMIT 1) AS first_user \
             FROM frames f LEFT JOIN session_branch_merges merge ON merge.id=( \
               SELECT latest.id FROM session_branch_merges latest WHERE latest.branch_frame_id=f.id \
               ORDER BY latest.created_at DESC,latest.summary_message_seq DESC,latest.id DESC LIMIT 1) \
             LEFT JOIN messages summary ON summary.frame_id=merge.source_frame_id \
               AND summary.seq=merge.summary_message_seq \
             WHERE f.branched_from=? AND f.project_id=? \
               AND f.parent_frame_id=f.id AND f.exploration_id IS NULL \
               AND f.branch_point_user_index IS NOT NULL \
               AND f.branch_point_kind IN ('before_user','after_response') \
             ORDER BY f.created_at,f.id",
        )
        .bind(source_session_id)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let title =
                    session_display_title(row.try_get("title")?, row.try_get("first_user")?);
                Ok(SessionBranchLink {
                    id: row.try_get("id")?,
                    title: title.strip_prefix("Branch: ").unwrap_or(&title).to_string(),
                    source_session_id: source_session_id.to_string(),
                    checkpoint_user_index: usize::try_from(
                        row.try_get::<i64, _>("branch_point_user_index")?,
                    )?,
                    checkpoint_kind: row.try_get("branch_point_kind")?,
                    merged: row
                        .try_get::<Option<i64>, _>("summary_message_seq")?
                        .is_some(),
                    merge_summary: row
                        .try_get::<Option<String>, _>("merge_summary")?
                        .and_then(|content| {
                            serde_json::from_str::<wisp_llm::Content>(&content).ok()
                        })
                        .map(|content| content.as_text()),
                })
            })
            .collect()
    }

    pub async fn list_mergeable_branch_ids(&self, project_id: &str) -> Result<HashSet<String>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_mergeable_branch_ids(project_id)).await;
        }
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM frames WHERE project_id=? AND parent_frame_id=id \
             AND exploration_id IS NULL AND branched_from IS NOT NULL \
             AND branch_point_user_index IS NOT NULL \
             AND branch_point_kind IN ('before_user','after_response')",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn list_session_branch_states(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, String>> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.list_session_branch_states(project_id)).await;
        }
        let rows = sqlx::query(
            "SELECT frame.id,frame.branch_point_kind, \
             EXISTS(SELECT 1 FROM session_branch_merges merge WHERE merge.branch_frame_id=frame.id) AS merged \
             FROM frames frame WHERE frame.project_id=? AND frame.branched_from IS NOT NULL \
             AND frame.branch_point_user_index IS NOT NULL",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                let kind: String = row.try_get("branch_point_kind")?;
                let merged = row.try_get::<i64, _>("merged")? != 0;
                Ok((
                    id,
                    if merged {
                        "merged"
                    } else if kind == "orphaned" {
                        "orphaned"
                    } else {
                        "active"
                    }
                    .to_string(),
                ))
            })
            .collect()
    }

    pub async fn session_branch_state(&self, frame_id: &str) -> Result<Option<&'static str>> {
        if let Some(store) = self.route_entity("frames", "id", frame_id).await? {
            return Box::pin(store.session_branch_state(frame_id)).await;
        }
        let row = sqlx::query(
            "SELECT branch_point_kind,EXISTS(SELECT 1 FROM session_branch_merges merge \
             WHERE merge.branch_frame_id=frames.id) AS merged FROM frames WHERE id=? \
             AND branched_from IS NOT NULL AND branch_point_user_index IS NOT NULL",
        )
        .bind(frame_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let kind: String = row.try_get("branch_point_kind")?;
            let merged = row.try_get::<i64, _>("merged")? != 0;
            Ok(if merged {
                "merged"
            } else if kind == "orphaned" {
                "orphaned"
            } else {
                "active"
            })
        })
        .transpose()
    }

    /// Whether `frame_id` is a branch frozen as read-only history: one
    /// that was brought back into its source, or one whose source lost the
    /// turn it split from. Both desktops refuse to write to one.
    pub async fn session_branch_frozen(&self, frame_id: &str) -> Result<bool> {
        Ok(branch_state_is_frozen(
            self.session_branch_state(frame_id).await?,
        ))
    }

    /// Whether `frame_id` is a conversation branch in any state: active,
    /// merged or orphaned. Both desktops refuse to branch one again
    /// ([`BRANCH_AGAIN_REFUSAL`]). A conversation only copied from another,
    /// with no turn it split after, is no branch.
    pub async fn session_is_branch(&self, frame_id: &str) -> Result<bool> {
        Ok(self.session_branch_state(frame_id).await?.is_some())
    }

    pub async fn preview_session_branch_merge(
        &self,
        branch_session_id: &str,
        project_id: &str,
    ) -> Result<SessionBranchMergePreview> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.preview_session_branch_merge(branch_session_id, project_id))
                .await;
        }
        let mut tx = self.pool.begin().await?;
        let preview = session_branch_merge_snapshot(&mut tx, branch_session_id, project_id)
            .await?
            .0;
        tx.rollback().await?;
        Ok(preview)
    }

    /// Append the user-approved branch summary to the main conversation's
    /// current tail. Mainline messages created after the checkpoint are never
    /// read, rewritten, or included in the branch guard.
    pub async fn merge_session_branch_summary(
        &self,
        branch_session_id: &str,
        project_id: &str,
        expected_guard_hash: &str,
        summary: &str,
    ) -> Result<SessionBranchMerge> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.merge_session_branch_summary(
                branch_session_id,
                project_id,
                expected_guard_hash,
                summary,
            ))
            .await;
        }
        let summary = summary.trim();
        if summary.is_empty() {
            anyhow::bail!("Branch merge summary cannot be empty");
        }
        if summary.chars().count() > 64_000 {
            anyhow::bail!("Branch merge summary is too long");
        }
        let mut tx = self.begin_write().await?;
        let already_merged: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM session_branch_merges WHERE branch_frame_id=?)",
        )
        .bind(branch_session_id)
        .fetch_one(&mut *tx)
        .await?;
        if already_merged {
            anyhow::bail!("Conversation branch has already been merged");
        }
        let (preview, _) =
            session_branch_merge_snapshot(&mut tx, branch_session_id, project_id).await?;
        if preview.guard_hash != expected_guard_hash {
            anyhow::bail!(
                "The branch changed while its summary was being prepared. Summarize it again."
            );
        }
        let summary_message_seq: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(seq),0)+1 FROM messages WHERE frame_id=?")
                .bind(&preview.main_session_id)
                .fetch_one(&mut *tx)
                .await?;
        let message = Message::assistant(summary);
        insert_message_row(
            &mut *tx,
            &preview.main_session_id,
            summary_message_seq,
            &message,
        )
        .await?;
        // Do not emit a normal Text event for the summary. Event replay
        // coalesces adjacent assistant text, so a tail-only merge could be
        // folded into the previous answer. The persisted message remains in
        // model context while branch metadata drives its checkpoint card.
        sqlx::query(
            "INSERT INTO session_branch_merges(id,source_frame_id,branch_frame_id,checkpoint_user_index,checkpoint_kind,summary_message_seq,guard_hash,created_at) \
             VALUES(?,?,?,?,?,?,?,?)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&preview.main_session_id)
        .bind(branch_session_id)
        .bind(i64::try_from(preview.checkpoint_user_index)?)
        .bind(&preview.checkpoint_kind)
        .bind(summary_message_seq)
        .bind(expected_guard_hash)
        .bind(chrono::Utc::now().timestamp())
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE frames SET updated_at=? WHERE id=?")
            .bind(chrono::Utc::now().timestamp())
            .bind(&preview.main_session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(SessionBranchMerge {
            main_session_id: preview.main_session_id,
            branch_session_id: branch_session_id.to_string(),
            summary_message_seq,
        })
    }

    pub async fn move_session_to_folder(
        &self,
        frame_id: &str,
        project_id: &str,
        folder_id: Option<&str>,
    ) -> Result<()> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.move_session_to_folder(frame_id, project_id, folder_id)).await;
        }
        if let Some(fid) = folder_id {
            let exists: Option<(String,)> =
                sqlx::query_as("SELECT id FROM folders WHERE id=? AND project_id=?")
                    .bind(fid)
                    .bind(project_id)
                    .fetch_optional(&self.pool)
                    .await?;
            if exists.is_none() {
                anyhow::bail!("Folder not found");
            }
        }
        let now = chrono::Utc::now().timestamp();
        let n = sqlx::query(
            // Move the persisted subtree, including descendants outside the loaded
            // sidebar page. Subagents move with their parent just like branches.
            // UNION also terminates malformed cyclic links.
            "WITH RECURSIVE family(id) AS ( \
                SELECT id FROM frames WHERE id=? AND project_id=? AND parent_frame_id=id \
                UNION \
                SELECT f.id FROM frames f JOIN family \
                    ON f.branched_from=family.id OR f.dispatched_from=family.id \
                WHERE f.project_id=? AND f.parent_frame_id=f.id AND f.exploration_id IS NULL \
             ) UPDATE frames SET folder_id=?, updated_at=? WHERE id IN (SELECT id FROM family)",
        )
        .bind(frame_id)
        .bind(project_id)
        .bind(project_id)
        .bind(folder_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        if n.rows_affected() == 0 {
            anyhow::bail!("Session not found");
        }
        Ok(())
    }

    /// Persist an artifact and mint an immutable version for its current location.

    pub async fn search_sessions(
        &self,
        project_id: Option<&str>,
        query: &str,
        limit: i64,
        session_id: Option<&str>,
        preferred_project_id: Option<&str>,
    ) -> Result<Vec<SessionSearchResult>> {
        self.search_sessions_excluding_projects(
            project_id,
            query,
            limit,
            session_id,
            preferred_project_id,
            &[],
        )
        .await
    }

    /// Apply project visibility before ranking/limiting, preserving the same
    /// title/body and activity ordering across local and routed project stores.
    pub async fn search_sessions_excluding_projects(
        &self,
        project_id: Option<&str>,
        query: &str,
        limit: i64,
        session_id: Option<&str>,
        preferred_project_id: Option<&str>,
        excluded_project_ids: &[String],
    ) -> Result<Vec<SessionSearchResult>> {
        self.search_sessions_with_options(
            project_id,
            query,
            limit,
            session_id,
            preferred_project_id,
            excluded_project_ids,
            SessionSearchOptions::default(),
        )
        .await
    }

    /// The full session search: project visibility and the shelved filter are
    /// applied before ranking/limiting. A keyword search may opt into shelved
    /// sessions; the empty-query recent list never includes them.
    pub async fn search_sessions_with_options(
        &self,
        project_id: Option<&str>,
        query: &str,
        limit: i64,
        session_id: Option<&str>,
        preferred_project_id: Option<&str>,
        excluded_project_ids: &[String],
        options: SessionSearchOptions,
    ) -> Result<Vec<SessionSearchResult>> {
        self.search_sessions_window(
            project_id,
            query,
            limit,
            0,
            session_id,
            preferred_project_id,
            excluded_project_ids,
            options,
        )
        .await
    }

    /// [`Self::search_sessions_with_options`] after skipping its first
    /// `offset` results, in the same order: the page that follows a list
    /// cut off at `limit`. A page is still at most 100 sessions.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_sessions_window(
        &self,
        project_id: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
        session_id: Option<&str>,
        preferred_project_id: Option<&str>,
        excluded_project_ids: &[String],
        options: SessionSearchOptions,
    ) -> Result<Vec<SessionSearchResult>> {
        self.search_sessions_rows(
            project_id,
            query,
            limit.clamp(1, 100),
            offset.max(0),
            session_id,
            preferred_project_id,
            excluded_project_ids,
            options,
        )
        .await
    }

    /// The search itself; `limit` is taken as given, so the projects kept
    /// in stores of their own can each be read far enough to be merged
    /// before a later page is cut out of them.
    #[allow(clippy::too_many_arguments)]
    async fn search_sessions_rows(
        &self,
        project_id: Option<&str>,
        query: &str,
        limit: i64,
        offset: i64,
        session_id: Option<&str>,
        preferred_project_id: Option<&str>,
        excluded_project_ids: &[String],
        options: SessionSearchOptions,
    ) -> Result<Vec<SessionSearchResult>> {
        if let Some(project_id) = project_id {
            if excluded_project_ids.iter().any(|id| id == project_id) {
                return Ok(Vec::new());
            }
            if let Some(store) = self.route_project(project_id).await? {
                return Box::pin(store.search_sessions_rows(
                    Some(project_id),
                    query,
                    limit,
                    offset,
                    session_id,
                    preferred_project_id,
                    excluded_project_ids,
                    options,
                ))
                .await;
            }
        } else if let Some(stores) = self.routed_projects().await? {
            let mut ranked = Vec::new();
            let q = query.trim().to_lowercase();
            let pattern = format!("%{q}%");
            for store in stores {
                let matches = Box::pin(store.search_sessions_rows(
                    project_id,
                    query,
                    offset.saturating_add(limit),
                    0,
                    session_id,
                    preferred_project_id,
                    excluded_project_ids,
                    options,
                ))
                .await?;
                for row in matches {
                    // Use the same SQLite LIKE/title expression as the local
                    // query; display titles can be truncated or synthesized.
                    let rank: (bool,i64) = sqlx::query_as("SELECT (?='' OR lower(COALESCE(NULLIF(f.title,''),(SELECT m.content FROM messages m WHERE m.frame_id=f.id AND m.role='user' ORDER BY m.seq LIMIT 1),'')) LIKE ?), f.rowid FROM frames f WHERE f.id=?")
                        .bind(&q).bind(&pattern).bind(&row.id).fetch_one(&store.pool).await?;
                    ranked.push((row, rank.0, rank.1));
                }
            }
            ranked.sort_by(|a, b| {
                (Some(b.0.project_id.as_str()) == preferred_project_id)
                    .cmp(&(Some(a.0.project_id.as_str()) == preferred_project_id))
                    .then(b.1.cmp(&a.1))
                    .then(b.0.activity_at.cmp(&a.0.activity_at))
                    .then(b.2.cmp(&a.2))
                    .then(b.0.id.cmp(&a.0.id))
            });
            return Ok(ranked
                .into_iter()
                .skip(offset as usize)
                .take(limit as usize)
                .map(|(row, _, _)| row)
                .collect());
        }
        let q = query.trim().to_lowercase();
        let pattern = format!("%{q}%");
        // Older read-only project databases have no `shelved` column: nothing
        // there is shelved, and the visibility filter is a constant for them.
        let shelved_expr = if Self::has_column(&self.pool, "frames", "shelved").await? {
            "COALESCE(f.shelved, 0)"
        } else {
            "0"
        };
        // A reference lookup by id ignores shelving, as does a keyword search
        // that opts in; the empty-query recent list never lists shelved rows.
        let shelved_filter =
            (session_id.is_none() && !(options.include_shelved && !q.is_empty())).then_some(false);
        let sql = format!(
            "WITH searchable_sessions AS ( \
                SELECT f.rowid AS frame_rowid, f.id AS id, f.project_id AS project_id, \
                    COALESCE(p.name,'') AS project_name, f.created_at AS created_at, \
                    COALESCE(f.title,'') AS custom_title, {shelved_expr} AS shelved, \
                    (SELECT content FROM messages m WHERE m.frame_id=f.id AND m.role='user' ORDER BY m.seq ASC LIMIT 1) AS first_user, \
                    (SELECT role FROM messages m WHERE m.frame_id=f.id ORDER BY m.seq DESC LIMIT 1) AS last_role, \
                    (SELECT COALESCE(MAX(ts), f.updated_at) FROM messages m WHERE m.frame_id=f.id) AS activity_at, \
                    (SELECT COALESCE(MAX(ts), f.updated_at) FROM messages m WHERE m.frame_id=f.id) > f.seen_at AS unseen \
                FROM frames f JOIN projects p ON p.id=f.project_id \
                WHERE f.parent_frame_id=f.id \
                  AND f.exploration_id IS NULL \
                  AND f.project_id NOT LIKE 'assistant:%' \
                  AND f.project_id NOT IN (SELECT value FROM json_each(?)) \
                  AND {listable} \
                  AND (? IS NULL OR f.project_id=?) \
                  AND (? IS NULL OR f.id=?) \
             ) \
             SELECT * FROM searchable_sessions s \
             WHERE (?='' OR lower(COALESCE(NULLIF(s.custom_title,''), s.first_user, '')) LIKE ? \
                OR EXISTS (SELECT 1 FROM messages m WHERE m.frame_id=s.id \
                    AND m.role!='system' \
                    AND lower(COALESCE(m.content,'')) LIKE ?)) \
             ORDER BY CASE WHEN ? IS NOT NULL AND s.project_id=? THEN 0 ELSE 1 END, \
                CASE WHEN ?='' OR lower(COALESCE(NULLIF(s.custom_title,''), s.first_user, '')) LIKE ? THEN 0 ELSE 1 END, \
                s.activity_at DESC, s.frame_rowid DESC LIMIT ? OFFSET ?",
            listable = format!("({}) AND ({})", self.session_listable_sql().await?,
                self.session_shelved_sql(shelved_filter).await?),
        );
        let rows = sqlx::query(&sql)
            .bind(serde_json::to_string(excluded_project_ids)?)
            .bind(project_id)
            .bind(project_id)
            .bind(session_id)
            .bind(session_id)
            .bind(&q)
            .bind(&pattern)
            .bind(&pattern)
            .bind(preferred_project_id)
            .bind(preferred_project_id)
            .bind(&q)
            .bind(&pattern)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                Ok(SessionSearchResult {
                    id: row.try_get("id")?,
                    project_id: row.try_get("project_id")?,
                    project_name: row.try_get("project_name")?,
                    title: session_display_title(
                        row.try_get::<Option<String>, _>("custom_title")?,
                        row.try_get::<Option<String>, _>("first_user")?,
                    ),
                    created_at: row.try_get("created_at")?,
                    activity_at: row.try_get("activity_at")?,
                    last_role: row.try_get("last_role")?,
                    unseen: row.try_get("unseen")?,
                    shelved: row.try_get::<i64, _>("shelved")? != 0,
                })
            })
            .collect()
    }

    pub async fn get_session_reference(&self, id: &str) -> Result<Option<SessionSearchResult>> {
        if let Some(store) = self.route_entity("frames", "id", id).await? {
            return Box::pin(store.get_session_reference(id)).await;
        }
        Ok(self
            .search_sessions(None, "", 1, Some(id), None)
            .await?
            .into_iter()
            .next())
    }

    /// Per-project totals for the Usage settings page. A project is the durable
    /// workspace boundary in Wisp; the hidden assistant project is omitted.
    pub async fn token_usage_by_project(&self) -> Result<Vec<ProjectTokenUsage>> {
        if let Some(stores) = self.available_projects().await? {
            let mut result = Vec::new();
            for store in stores {
                result.extend(Box::pin(store.token_usage_by_project()).await?);
            }
            result.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then(b.project_id.cmp(&a.project_id))
            });

            return Ok(result);
        }
        let rows = sqlx::query(
            "WITH session_usage AS (\
                SELECT r.id AS id, r.project_id AS project_id, r.updated_at AS updated_at, \
                    SUM(COALESCE(json_extract(e.event_json,'$.input'),0)) AS input, \
                    SUM(COALESCE(json_extract(e.event_json,'$.output'),0)) AS output, \
                    SUM(COALESCE(json_extract(e.event_json,'$.reasoning'),0)) AS reasoning, \
                    SUM(COALESCE(json_extract(e.event_json,'$.cached'),0)) AS cached \
                FROM session_ui_events e \
                JOIN frames f ON f.id = e.frame_id \
                JOIN frames r ON r.id = COALESCE(f.root_frame_id, f.id) \
                WHERE e.event_json LIKE '{\"kind\":\"Usage\"%' \
                GROUP BY r.id\
             ) \
             SELECT p.id AS project_id, COALESCE(p.name,'') AS name, \
                    COALESCE(p.workspace_dir,'') AS workspace_dir, \
                    MAX(s.updated_at) AS updated_at, COUNT(*) AS session_count, \
                    SUM(s.input) AS input, SUM(s.output) AS output, \
                    SUM(s.reasoning) AS reasoning, SUM(s.cached) AS cached \
             FROM session_usage s JOIN projects p ON p.id = s.project_id \
             WHERE p.id NOT LIKE 'assistant:%' \
             GROUP BY p.id ORDER BY updated_at DESC, p.id DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(ProjectTokenUsage {
                    project_id: row.try_get("project_id")?,
                    name: row.try_get("name")?,
                    workspace_dir: row.try_get("workspace_dir")?,
                    updated_at: row.try_get("updated_at")?,
                    session_count: row.try_get("session_count")?,
                    input: row.try_get("input")?,
                    output: row.try_get("output")?,
                    reasoning: row.try_get("reasoning")?,
                    cached: row.try_get("cached")?,
                })
            })
            .collect()
    }

    /// Daily input + output token totals for 53 calendar weeks. New Usage
    /// events carry their own timestamp; legacy events fall back to the root
    /// session's last activity because no round timestamp was persisted then.
    pub async fn token_usage_activity(&self) -> Result<Vec<TokenUsageDay>> {
        if let Some(stores) = self.available_projects().await? {
            let mut merged = std::collections::BTreeMap::<_, TokenUsageDay>::new();
            for store in stores {
                for row in Box::pin(store.token_usage_activity()).await? {
                    let key = row.date.clone();
                    if let Some(existing) = merged.get_mut(&key) {
                        existing.tokens += row.tokens;
                    } else {
                        merged.insert(key, row);
                    }
                }
            }
            let mut result: Vec<_> = merged.into_values().collect();
            result.sort_by(|a, b| a.date.cmp(&b.date));
            return Ok(result);
        }
        let rows = sqlx::query(
            "SELECT date(COALESCE(\
                        NULLIF(CAST(json_extract(e.event_json,'$.created_at') AS INTEGER),0),\
                        r.updated_at\
                    ),'unixepoch','localtime') AS day, \
                    SUM(COALESCE(json_extract(e.event_json,'$.input'),0) + \
                        COALESCE(json_extract(e.event_json,'$.output'),0)) AS tokens \
             FROM session_ui_events e \
             JOIN frames f ON f.id=e.frame_id \
             JOIN frames r ON r.id=COALESCE(f.root_frame_id,f.id) \
             JOIN projects p ON p.id=r.project_id \
             WHERE p.id NOT LIKE 'assistant:%' \
               AND e.event_json LIKE '{\"kind\":\"Usage\"%' \
             GROUP BY day",
        )
        .fetch_all(&self.pool)
        .await?;
        let totals = rows
            .into_iter()
            .map(|row| Ok((row.try_get("day")?, row.try_get("tokens")?)))
            .collect::<Result<HashMap<String, i64>>>()?;
        let today = Local::now().date_naive();
        let start =
            today - Duration::days(i64::from(today.weekday().num_days_from_monday()) + 52 * 7);
        Ok((0..53 * 7)
            .map(|offset| {
                let date = start + Duration::days(offset);
                let key = date.format("%Y-%m-%d").to_string();
                TokenUsageDay {
                    tokens: totals.get(&key).copied().unwrap_or(0),
                    future: date > today,
                    date: key,
                }
            })
            .collect())
    }

    /// Input + output token share by the model selected for each round.
    /// Legacy events use their frame's current model binding as a fallback.
    pub async fn token_usage_by_model(&self) -> Result<Vec<ModelTokenUsage>> {
        if let Some(stores) = self.available_projects().await? {
            let mut merged = std::collections::BTreeMap::<_, ModelTokenUsage>::new();
            for store in stores {
                for row in Box::pin(store.token_usage_by_model()).await? {
                    let key = row.model.clone();
                    if let Some(existing) = merged.get_mut(&key) {
                        existing.tokens += row.tokens;
                    } else {
                        merged.insert(key, row);
                    }
                }
            }
            let mut result: Vec<_> = merged.into_values().collect();
            result.sort_by(|a, b| b.tokens.cmp(&a.tokens).then(a.model.cmp(&b.model)));
            return Ok(result);
        }
        let rows = sqlx::query(
            "SELECT COALESCE(\
                        NULLIF(json_extract(e.event_json,'$.model'),''),\
                        NULLIF(f.model,''),\
                        'unknown'\
                    ) AS model_key, \
                    SUM(COALESCE(json_extract(e.event_json,'$.input'),0) + \
                        COALESCE(json_extract(e.event_json,'$.output'),0)) AS tokens \
             FROM session_ui_events e \
             JOIN frames f ON f.id=e.frame_id \
             JOIN frames r ON r.id=COALESCE(f.root_frame_id,f.id) \
             JOIN projects p ON p.id=r.project_id \
             WHERE p.id NOT LIKE 'assistant:%' \
               AND e.event_json LIKE '{\"kind\":\"Usage\"%' \
             GROUP BY model_key ORDER BY tokens DESC, model_key",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(ModelTokenUsage {
                    model: row.try_get("model_key")?,
                    tokens: row.try_get("tokens")?,
                })
            })
            .collect()
    }

    /// Ranked SKILL (`use_skill`) and MCP (`mcp:*`) tool-call counts from
    /// persisted transcript events. Skill identity comes from the call preview
    /// (the skill name); skipped-batch placeholders are ignored.
    pub async fn tool_call_usage_ranking(&self) -> Result<Vec<ToolCallUsage>> {
        if let Some(stores) = self.available_projects().await? {
            let mut merged = std::collections::BTreeMap::<_, ToolCallUsage>::new();
            for store in stores {
                for row in Box::pin(store.tool_call_usage_ranking()).await? {
                    let key = (row.kind.clone(), row.name.clone());
                    if let Some(existing) = merged.get_mut(&key) {
                        existing.calls += row.calls;
                    } else {
                        merged.insert(key, row);
                    }
                }
            }
            let mut result: Vec<_> = merged.into_values().collect();
            result.sort_by(|a, b| {
                b.calls
                    .cmp(&a.calls)
                    .then(a.kind.cmp(&b.kind))
                    .then(a.name.cmp(&b.name))
            });
            return Ok(result);
        }
        let rows = sqlx::query(
            "SELECT kind, name, COUNT(*) AS calls FROM (\
                SELECT CASE \
                        WHEN json_extract(e.event_json,'$.name') = 'use_skill' THEN 'skill' \
                        ELSE 'mcp' \
                    END AS kind, \
                    CASE \
                        WHEN json_extract(e.event_json,'$.name') = 'use_skill' THEN \
                            COALESCE(\
                                NULLIF(TRIM(json_extract(e.event_json,'$.preview')),''),\
                                'unknown'\
                            ) \
                        ELSE COALESCE(\
                            NULLIF(SUBSTR(json_extract(e.event_json,'$.name'),5),''),\
                            'unknown'\
                        ) \
                    END AS name \
                FROM session_ui_events e \
                JOIN frames f ON f.id=e.frame_id \
                JOIN frames r ON r.id=COALESCE(f.root_frame_id,f.id) \
                JOIN projects p ON p.id=r.project_id \
                WHERE p.id NOT LIKE 'assistant:%' \
                  AND e.event_json LIKE '{\"kind\":\"ToolCall\"%' \
                  AND (\
                        json_extract(e.event_json,'$.name') LIKE 'mcp:%' \
                        OR (\
                            json_extract(e.event_json,'$.name') = 'use_skill' \
                            AND COALESCE(json_extract(e.event_json,'$.preview'),'') \
                                NOT LIKE 'Skipped%' \
                        )\
                  )\
             ) ranked \
             GROUP BY kind, name \
             ORDER BY calls DESC, kind, name",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(ToolCallUsage {
                    kind: row.try_get("kind")?,
                    name: row.try_get("name")?,
                    calls: row.try_get("calls")?,
                })
            })
            .collect()
    }

    /// How often each tool was called, from the model's own messages in
    /// every project but the research assistant's: `(tool, skill, calls)`,
    /// where `skill` is the skill a `use_skill` call named. For hosts that
    /// keep no `ToolCall` events, as the embedded desktop host does not.
    pub async fn tool_call_counts(&self) -> Result<Vec<(String, Option<String>, i64)>> {
        if let Some(stores) = self.available_projects().await? {
            let mut merged = std::collections::BTreeMap::<(String, Option<String>), i64>::new();
            for store in stores {
                for (tool, skill, calls) in Box::pin(store.tool_call_counts()).await? {
                    *merged.entry((tool, skill)).or_default() += calls;
                }
            }
            return Ok(merged
                .into_iter()
                .map(|((tool, skill), calls)| (tool, skill, calls))
                .collect());
        }
        let rows = sqlx::query(
            "SELECT json_extract(call.value,'$.function.name') AS tool, \
                    CASE WHEN json_extract(call.value,'$.function.name') = 'use_skill' \
                         AND json_valid(json_extract(call.value,'$.function.arguments')) \
                    THEN NULLIF(TRIM(json_extract(\
                            json_extract(call.value,'$.function.arguments'),'$.name')),'') \
                    END AS skill, \
                    COUNT(*) AS calls \
             FROM messages m \
             JOIN frames f ON f.id=m.frame_id \
             JOIN frames r ON r.id=COALESCE(f.root_frame_id,f.id) \
             JOIN projects p ON p.id=r.project_id, \
                  json_each(m.tool_calls) AS call \
             WHERE m.role='assistant' AND m.tool_calls IS NOT NULL \
               AND json_valid(m.tool_calls) AND p.id NOT LIKE 'assistant:%' \
             GROUP BY tool, skill",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.try_get::<Option<String>, _>("tool")?
                        .unwrap_or_default(),
                    row.try_get("skill")?,
                    row.try_get("calls")?,
                ))
            })
            .filter(|row: &Result<(String, Option<String>, i64)>| {
                row.as_ref().map_or(true, |(tool, _, _)| !tool.is_empty())
            })
            .collect()
    }

    /// One project workspace's session usage, newest first. Sub-agent frames
    /// fold into their root session. Serde tags internally-tagged enums first,
    /// so the LIKE prefix is a cheap exact filter for `Usage` events.
    pub async fn token_usage_by_session(
        &self,
        project_id: &str,
        offset: i64,
        limit: i64,
    ) -> Result<SessionTokenUsagePage> {
        if let Some(store) = self.route_project(project_id).await? {
            return Box::pin(store.token_usage_by_session(project_id, offset, limit)).await;
        }
        let total = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT r.id) \
             FROM session_ui_events e \
             JOIN frames f ON f.id = e.frame_id \
             JOIN frames r ON r.id = COALESCE(f.root_frame_id, f.id) \
             WHERE r.project_id=? AND e.event_json LIKE '{\"kind\":\"Usage\"%'",
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        let rows = sqlx::query(
            "SELECT r.id AS id, r.title AS custom_title, r.updated_at AS updated_at, \
                    (SELECT content FROM messages m WHERE m.frame_id = r.id AND m.role='user' ORDER BY m.seq ASC LIMIT 1) AS first_user, \
                    SUM(COALESCE(json_extract(e.event_json,'$.input'),0)) AS input, \
                    SUM(COALESCE(json_extract(e.event_json,'$.output'),0)) AS output, \
                    SUM(COALESCE(json_extract(e.event_json,'$.reasoning'),0)) AS reasoning, \
                    SUM(COALESCE(json_extract(e.event_json,'$.cached'),0)) AS cached \
             FROM session_ui_events e \
             JOIN frames f ON f.id = e.frame_id \
             JOIN frames r ON r.id = COALESCE(f.root_frame_id, f.id) \
             WHERE r.project_id=? AND e.event_json LIKE '{\"kind\":\"Usage\"%' \
             GROUP BY r.id ORDER BY r.updated_at DESC, r.id DESC LIMIT ? OFFSET ?",
        )
        .bind(project_id)
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        let items = rows
            .into_iter()
            .map(|row| {
                Ok(SessionTokenUsage {
                    id: row.try_get("id")?,
                    title: session_display_title(
                        row.try_get::<Option<String>, _>("custom_title")?,
                        row.try_get::<Option<String>, _>("first_user")?,
                    ),
                    updated_at: row.try_get("updated_at")?,
                    input: row.try_get("input")?,
                    output: row.try_get("output")?,
                    reasoning: row.try_get("reasoning")?,
                    cached: row.try_get("cached")?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(SessionTokenUsagePage { items, total })
    }
}
