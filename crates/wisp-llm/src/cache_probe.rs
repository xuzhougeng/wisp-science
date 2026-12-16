//! Prompt-cache probe.
//!
//! For every model request made through [`crate::build`], the probe records
//! how much of the request the provider could have served from its prompt
//! cache and how much the provider says it did. The first number comes from
//! the request itself: a provider caches by prefix, so the reusable part of a
//! request is the longest run of leading segments (tool schemas, system
//! prompt, then messages) it shares with a request this process already sent
//! to the same endpoint and model. The second comes from the usage the
//! provider returns.
//!
//! Keeping the two apart separates what Wisp controls from what it does not:
//!
//! - **Resent** input was already sent earlier in the conversation but sits
//!   behind a segment that changed, so it is billed again. That is a request
//!   shaping problem (context inserted before old messages, a tool list that
//!   changed, a rewritten history).
//! - **Reusable** input the provider did not serve from cache is a provider
//!   effect (expired entry, minimum cacheable size, a cache that needs an
//!   option Wisp does not send).
//!
//! The probe is off unless `WISP_CACHE_PROBE` names a file; records are
//! appended to it as JSON lines. A record holds sizes, positions and token
//! counts only, never prompt text.
//! See `docs/reasoning-replay-and-prompt-cache.md`.

use crate::message::{Message, ToolSchema, Usage};
use crate::provider::{LlmError, Provider, Result, StreamSink};
use crate::Completion;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

pub const SCHEMA: &str = "wisp.cache-probe.v1";
/// Environment variable naming the JSONL file the probe appends to.
pub const ENV_VAR: &str = "WISP_CACHE_PROBE";
/// Providers do not cache short prefixes (the floor is 512 to 4,096 tokens
/// depending on provider and model), so a reusable prefix shorter than this
/// says nothing about the cache either way.
pub const MIN_CACHEABLE_TOKENS: u64 = 1024;

/// Earlier requests remembered per endpoint and model.
const POOL_LIMIT: usize = 64;
/// Earlier requests remembered per conversation. A request that a later one
/// of the same conversation starts with is forgotten at once, so this bounds
/// the unrelated threads (review, follow-up and memory calls) kept beside the
/// conversation itself.
const SESSION_KEEP: usize = 8;
/// A reusable prefix left alone this long may have expired at the provider.
const STALE_IDLE_MS: u64 = 5 * 60 * 1000;

/// One ordered piece of a request, in the order the provider reads the
/// prompt. Two segments are the same when kind, content hash and size match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Segment {
    pub kind: &'static str,
    hash: u64,
    pub bytes: u64,
}

impl Segment {
    pub fn new(kind: &'static str, value: &Value) -> Self {
        let encoded = serde_json::to_vec(value).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(kind.as_bytes());
        hasher.update([0]);
        hasher.update(&encoded);
        let digest = hasher.finalize();
        let mut head = [0_u8; 8];
        head.copy_from_slice(&digest[..8]);
        Self {
            kind,
            hash: u64::from_be_bytes(head),
            bytes: encoded.len() as u64,
        }
    }
}

fn items<'a>(body: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter())
        .into_iter()
        .flatten()
}

fn role_kind(role: Option<&str>) -> &'static str {
    match role {
        Some("system" | "developer") => "system",
        Some("user") => "user",
        Some("assistant") => "assistant",
        Some("tool") => "tool_result",
        _ => "other",
    }
}

/// Segments of a Chat Completions body: tool schemas, then one per message.
pub fn chat_segments(body: &Value) -> Vec<Segment> {
    let mut segments: Vec<Segment> = items(body, "tools")
        .map(|tool| Segment::new("tool", tool))
        .collect();
    segments.extend(items(body, "messages").map(|message| {
        let role = message.get("role").and_then(Value::as_str);
        Segment::new(role_kind(role), message)
    }));
    segments
}

/// Segments of an Anthropic Messages body: tool schemas, the system prompt,
/// then one per content block. Blocks rather than messages, because a tool
/// result and the user text that follows it are merged into one message only
/// once that text exists, and the provider still reads the same prefix.
pub fn anthropic_segments(body: &Value) -> Vec<Segment> {
    let mut segments: Vec<Segment> = items(body, "tools")
        .map(|tool| Segment::new("tool", tool))
        .collect();
    match body.get("system") {
        Some(Value::Array(blocks)) => {
            segments.extend(blocks.iter().map(|block| Segment::new("system", block)));
        }
        Some(Value::Null) | None => {}
        Some(system) => segments.push(Segment::new("system", system)),
    }
    for message in items(body, "messages") {
        let assistant = message.get("role").and_then(Value::as_str) == Some("assistant");
        let block_kind = |block: &Value| {
            if assistant {
                "assistant"
            } else if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                "tool_result"
            } else {
                "user"
            }
        };
        match message.get("content") {
            Some(Value::Array(blocks)) => {
                segments.extend(
                    blocks
                        .iter()
                        .map(|block| Segment::new(block_kind(block), block)),
                );
            }
            Some(content) => segments.push(Segment::new(block_kind(content), content)),
            None => {}
        }
    }
    segments
}

/// Segments of a Responses body: tool schemas, instructions, then one per
/// input item.
pub fn responses_segments(body: &Value) -> Vec<Segment> {
    let mut segments: Vec<Segment> = items(body, "tools")
        .map(|tool| Segment::new("tool", tool))
        .collect();
    if let Some(instructions) = body.get("instructions").filter(|value| !value.is_null()) {
        segments.push(Segment::new("system", instructions));
    }
    segments.extend(items(body, "input").map(|item| {
        let kind = match item.get("type").and_then(Value::as_str) {
            Some("function_call") => "assistant",
            Some("function_call_output") => "tool_result",
            _ => role_kind(item.get("role").and_then(Value::as_str)),
        };
        Segment::new(kind, item)
    }));
    segments
}

/// Whose cache a request can share: provider caches are per endpoint and
/// model, and `session_id` names the conversation inside that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lineage {
    pub session_id: String,
    pub provider: String,
    pub endpoint: String,
    pub model: String,
}

/// Host (and port, when one is given) of an API base URL.
pub fn endpoint_label(base_url: &str) -> String {
    match url::Url::parse(base_url) {
        Ok(url) => match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_string(),
            (None, _) => base_url.to_string(),
        },
        Err(_) => base_url.to_string(),
    }
}

/// How a request relates to the closest earlier request of its conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// Nothing from this conversation was sent before.
    First,
    /// Starts with that whole request, so all of it is reusable.
    Extends,
    /// Shares only part of it; `divergence` says where it stopped matching.
    Diverges,
    /// Shares nothing with any of them (a side call with its own prompt).
    Unrelated,
}

impl Relation {
    pub fn as_str(self) -> &'static str {
        match self {
            Relation::First => "first",
            Relation::Extends => "extends",
            Relation::Diverges => "diverges",
            Relation::Unrelated => "unrelated",
        }
    }
}

/// Where the reusable prefix of a request was sent before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrefixSource {
    None,
    Session,
    OtherSession,
}

/// What the provider did with the reusable prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The request failed.
    Failed,
    /// The provider returned no input token count.
    Unreported,
    /// Nothing reusable: no earlier request shares a prefix with this one.
    Cold,
    /// The reusable prefix is below [`MIN_CACHEABLE_TOKENS`].
    TooSmall,
    /// At least 80% of the reusable prefix came from cache.
    Hit,
    /// Between 20% and 80%.
    Partial,
    /// Under 20%.
    Miss,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Failed => "failed",
            Verdict::Unreported => "unreported",
            Verdict::Cold => "cold",
            Verdict::TooSmall => "too_small",
            Verdict::Hit => "hit",
            Verdict::Partial => "partial",
            Verdict::Miss => "miss",
        }
    }
}

/// The first segment of a request that no longer matched its parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Divergence {
    /// Zero-based position of that segment.
    pub segment: u64,
    /// Its kind in this request, or `end` when the request stops there.
    pub kind: String,
    /// Its kind in the parent request.
    pub parent_kind: String,
    /// Parent bytes after the shared prefix: cached, and not reusable here.
    pub dropped_bytes: u64,
    /// Bytes after the shared prefix that the parent also carried after it:
    /// sent before, billed again because of where they now sit.
    pub resent_bytes: u64,
}

/// One request as the probe saw it. Sizes are bytes of the request body's
/// JSON; token figures derived from them scale the provider's own input
/// token count by the byte share, so they are estimates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeRecord {
    pub schema: String,
    /// Unix epoch milliseconds when the request was sent.
    pub ts_ms: u64,
    pub session_id: String,
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    /// Ordinal of the request within its conversation, from 1, per process.
    pub request: u64,
    pub segments: u64,
    pub request_bytes: u64,
    pub relation: Relation,
    /// Leading bytes shared with the parent request of the conversation.
    pub session_prefix_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence: Option<Divergence>,
    /// Leading bytes shared with any earlier request to this endpoint and
    /// model, from any conversation.
    pub reusable_prefix_bytes: u64,
    pub reusable_from: PrefixSource,
    /// Milliseconds since the request that supplied the reusable prefix
    /// finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
    pub duration_ms: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// Input tokens the reusable prefix accounts for.
    pub expected_cached_tokens: u64,
    /// Input tokens `divergence.resent_bytes` accounts for.
    pub resent_tokens: u64,
    pub verdict: Verdict,
}

struct Seen {
    session_id: String,
    at_ms: u64,
    segments: Vec<Segment>,
}

#[derive(Default)]
struct Pool {
    /// Oldest first.
    seen: VecDeque<Seen>,
    requests: HashMap<String, u64>,
}

type PoolKey = (String, String, String);

/// A request the probe has measured and is waiting on the answer for.
pub struct Pending {
    lineage: Lineage,
    segments: Vec<Segment>,
    started_ms: u64,
    request: u64,
    request_bytes: u64,
    relation: Relation,
    session_prefix_bytes: u64,
    divergence: Option<Divergence>,
    reusable_prefix_bytes: u64,
    reusable_from: PrefixSource,
    idle_ms: Option<u64>,
}

pub struct CacheProbe {
    pools: Mutex<HashMap<PoolKey, Pool>>,
    sink: Mutex<Box<dyn Write + Send>>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn total_bytes(segments: &[Segment]) -> u64 {
    segments.iter().map(|segment| segment.bytes).sum()
}

/// Number and byte size of the leading segments two requests share.
fn common_prefix(earlier: &[Segment], current: &[Segment]) -> (usize, u64) {
    let count = earlier
        .iter()
        .zip(current)
        .take_while(|(a, b)| a == b)
        .count();
    (count, total_bytes(&current[..count]))
}

/// Bytes of `current` that `parent` also carries, counting each parent
/// segment once.
fn resent_bytes(parent: &[Segment], current: &[Segment]) -> u64 {
    let mut available: HashMap<Segment, u64> = HashMap::new();
    for segment in parent {
        *available.entry(*segment).or_insert(0) += 1;
    }
    let mut bytes = 0;
    for segment in current {
        if let Some(left) = available.get_mut(segment).filter(|left| **left > 0) {
            *left -= 1;
            bytes += segment.bytes;
        }
    }
    bytes
}

fn scale(tokens: u64, part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    (u128::from(tokens) * u128::from(part.min(whole)) / u128::from(whole)) as u64
}

fn error_label(error: &LlmError) -> String {
    match error {
        LlmError::Api { status, .. } => format!("api_{status}"),
        LlmError::Http(_) => "http".into(),
        LlmError::Decode(_) => "decode".into(),
        LlmError::Config(_) => "config".into(),
        LlmError::Incomplete => "incomplete".into(),
        LlmError::NotCompleted { status, .. } => format!("not_completed_{status}"),
    }
}

impl CacheProbe {
    pub fn new(sink: impl Write + Send + 'static) -> Self {
        Self {
            pools: Mutex::new(HashMap::new()),
            sink: Mutex::new(Box::new(sink)),
        }
    }

    /// Append records to `path`, creating it and its directory when missing.
    pub fn to_file(path: &std::path::Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self::new(file))
    }

    /// Measure a request against what was sent before it. Call
    /// [`CacheProbe::finish`] with the outcome to record it.
    pub fn begin(&self, lineage: &Lineage, segments: Vec<Segment>) -> Pending {
        self.begin_at(lineage, segments, now_ms())
    }

    pub fn finish(
        &self,
        pending: Pending,
        outcome: std::result::Result<&Usage, &LlmError>,
    ) -> ProbeRecord {
        self.finish_at(pending, outcome, now_ms())
    }

    fn begin_at(&self, lineage: &Lineage, segments: Vec<Segment>, now: u64) -> Pending {
        let request_bytes = total_bytes(&segments);
        let mut pools = self.pools.lock().unwrap_or_else(|lock| lock.into_inner());
        let pool = pools
            .entry((
                lineage.provider.clone(),
                lineage.endpoint.clone(),
                lineage.model.clone(),
            ))
            .or_default();
        let request = {
            let count = pool.requests.entry(lineage.session_id.clone()).or_insert(0);
            *count += 1;
            *count
        };

        // The parent is the request of this conversation sharing the longest
        // prefix; on a tie the most recent, so a request that fits an older
        // one but not the latest is judged against the latest.
        let mut parent: Option<(&Seen, usize, u64)> = None;
        // The reusable prefix may come from any conversation.
        let mut reusable: Option<(&Seen, u64, bool)> = None;
        for seen in &pool.seen {
            let (count, shared) = common_prefix(&seen.segments, &segments);
            let same_session = seen.session_id == lineage.session_id;
            if same_session && parent.is_none_or(|(_, _, best)| shared >= best) {
                parent = Some((seen, count, shared));
            }
            if shared > 0
                && reusable.is_none_or(|(_, best, best_same)| {
                    shared > best || (shared == best && (same_session || !best_same))
                })
            {
                reusable = Some((seen, shared, same_session));
            }
        }

        let (relation, session_prefix_bytes, divergence) = match parent {
            None => (Relation::First, 0, None),
            Some((seen, count, shared)) if count == seen.segments.len() => {
                (Relation::Extends, shared, None)
            }
            Some((_, 0, _)) => (Relation::Unrelated, 0, None),
            Some((seen, count, shared)) => {
                let divergence = Divergence {
                    segment: count as u64,
                    kind: segments.get(count).map_or("end", |s| s.kind).to_string(),
                    parent_kind: seen.segments[count].kind.to_string(),
                    dropped_bytes: total_bytes(&seen.segments[count..]),
                    resent_bytes: resent_bytes(&seen.segments[count..], &segments[count..]),
                };
                (Relation::Diverges, shared, Some(divergence))
            }
        };
        let (reusable_prefix_bytes, reusable_from, idle_ms) = match reusable {
            None => (0, PrefixSource::None, None),
            Some((seen, shared, same_session)) => (
                shared,
                if same_session {
                    PrefixSource::Session
                } else {
                    PrefixSource::OtherSession
                },
                Some(now.saturating_sub(seen.at_ms)),
            ),
        };

        Pending {
            lineage: lineage.clone(),
            segments,
            started_ms: now,
            request,
            request_bytes,
            relation,
            session_prefix_bytes,
            divergence,
            reusable_prefix_bytes,
            reusable_from,
            idle_ms,
        }
    }

    fn finish_at(
        &self,
        pending: Pending,
        outcome: std::result::Result<&Usage, &LlmError>,
        now: u64,
    ) -> ProbeRecord {
        let usage = outcome.ok().cloned().unwrap_or_default();
        let error = outcome.err().map(error_label);
        let expected_cached_tokens = scale(
            usage.input_tokens,
            pending.reusable_prefix_bytes,
            pending.request_bytes,
        );
        let resent_tokens = scale(
            usage.input_tokens,
            pending.divergence.as_ref().map_or(0, |d| d.resent_bytes),
            pending.request_bytes,
        );
        let verdict = if error.is_some() {
            Verdict::Failed
        } else if usage.input_tokens == 0 {
            Verdict::Unreported
        } else if pending.reusable_prefix_bytes == 0 {
            Verdict::Cold
        } else if expected_cached_tokens < MIN_CACHEABLE_TOKENS {
            Verdict::TooSmall
        } else if usage.cached_input_tokens * 5 >= expected_cached_tokens * 4 {
            Verdict::Hit
        } else if usage.cached_input_tokens * 5 >= expected_cached_tokens {
            Verdict::Partial
        } else {
            Verdict::Miss
        };
        let record = ProbeRecord {
            schema: SCHEMA.into(),
            ts_ms: pending.started_ms,
            session_id: pending.lineage.session_id.clone(),
            provider: pending.lineage.provider.clone(),
            endpoint: pending.lineage.endpoint.clone(),
            model: pending.lineage.model.clone(),
            request: pending.request,
            segments: pending.segments.len() as u64,
            request_bytes: pending.request_bytes,
            relation: pending.relation,
            session_prefix_bytes: pending.session_prefix_bytes,
            divergence: pending.divergence,
            reusable_prefix_bytes: pending.reusable_prefix_bytes,
            reusable_from: pending.reusable_from,
            idle_ms: pending.idle_ms,
            duration_ms: now.saturating_sub(pending.started_ms),
            ok: error.is_none(),
            error,
            input_tokens: usage.input_tokens,
            cached_input_tokens: usage.cached_input_tokens,
            output_tokens: usage.output_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            expected_cached_tokens,
            resent_tokens,
            verdict,
        };

        if record.ok {
            self.remember(&pending.lineage, pending.segments, now);
        }
        if let Ok(line) = serde_json::to_string(&record) {
            let mut sink = self.sink.lock().unwrap_or_else(|lock| lock.into_inner());
            if let Err(error) = writeln!(sink, "{line}").and_then(|()| sink.flush()) {
                tracing::warn!(target: "wisp", %error, "cache probe record was not written");
            }
        }
        record
    }

    fn remember(&self, lineage: &Lineage, segments: Vec<Segment>, now: u64) {
        let mut pools = self.pools.lock().unwrap_or_else(|lock| lock.into_inner());
        let pool = pools
            .entry((
                lineage.provider.clone(),
                lineage.endpoint.clone(),
                lineage.model.clone(),
            ))
            .or_default();
        // A request this one starts with can never share more with a later
        // request than this one does.
        pool.seen.retain(|seen| {
            seen.session_id != lineage.session_id
                || common_prefix(&seen.segments, &segments).0 != seen.segments.len()
        });
        pool.seen.push_back(Seen {
            session_id: lineage.session_id.clone(),
            at_ms: now,
            segments,
        });
        let mut extra = pool
            .seen
            .iter()
            .filter(|seen| seen.session_id == lineage.session_id)
            .count()
            .saturating_sub(SESSION_KEEP);
        pool.seen.retain(|seen| {
            let drop = extra > 0 && seen.session_id == lineage.session_id;
            if drop {
                extra -= 1;
            }
            !drop
        });
        while pool.seen.len() > POOL_LIMIT {
            pool.seen.pop_front();
        }
    }
}

/// The process-wide probe, when `WISP_CACHE_PROBE` names a writable file.
pub fn global() -> Option<Arc<CacheProbe>> {
    static GLOBAL: OnceLock<Option<Arc<CacheProbe>>> = OnceLock::new();
    GLOBAL
        .get_or_init(|| {
            let path = std::env::var_os(ENV_VAR).filter(|value| !value.is_empty())?;
            let path = std::path::PathBuf::from(path);
            match CacheProbe::to_file(&path) {
                Ok(probe) => {
                    tracing::info!(target: "wisp", path = %path.display(), "cache probe enabled");
                    Some(Arc::new(probe))
                }
                Err(error) => {
                    tracing::warn!(
                        target: "wisp",
                        path = %path.display(),
                        %error,
                        "cache probe file could not be opened; probe disabled"
                    );
                    None
                }
            }
        })
        .clone()
}

/// A provider that can describe the request it would send.
pub(crate) trait WireShape {
    fn cache_segments(&self, messages: &[Message], tools: &[ToolSchema]) -> Vec<Segment>;
}

/// Wrap `inner` so each request is measured, or return it unchanged when no
/// probe is given.
pub(crate) fn attach<P>(
    inner: P,
    probe: Option<Arc<CacheProbe>>,
    session_id: String,
    endpoint: String,
) -> Box<dyn Provider>
where
    P: Provider + WireShape + 'static,
{
    let Some(probe) = probe else {
        return Box::new(inner);
    };
    let lineage = Lineage {
        session_id,
        provider: inner.name().to_string(),
        endpoint,
        model: inner.model().to_string(),
    };
    Box::new(ProbedProvider {
        inner,
        probe,
        lineage,
    })
}

struct ProbedProvider<P> {
    inner: P,
    probe: Arc<CacheProbe>,
    lineage: Lineage,
}

impl<P: WireShape> ProbedProvider<P> {
    fn begin(&self, messages: &[Message], tools: &[ToolSchema]) -> Pending {
        self.probe
            .begin(&self.lineage, self.inner.cache_segments(messages, tools))
    }

    fn finish(&self, pending: Pending, result: &Result<Completion>) {
        self.probe
            .finish(pending, result.as_ref().map(|completion| &completion.usage));
    }
}

#[async_trait]
impl<P: Provider + WireShape> Provider for ProbedProvider<P> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn model(&self) -> &str {
        self.inner.model()
    }
    fn max_output_tokens(&self) -> Option<u64> {
        self.inner.max_output_tokens()
    }
    async fn complete(&self, messages: &[Message], tools: &[ToolSchema]) -> Result<Completion> {
        let pending = self.begin(messages, tools);
        let result = self.inner.complete(messages, tools).await;
        self.finish(pending, &result);
        result
    }
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSchema],
        sink: &mut dyn StreamSink,
    ) -> Result<Completion> {
        let pending = self.begin(messages, tools);
        let result = self.inner.stream(messages, tools, sink).await;
        self.finish(pending, &result);
        result
    }
}

/// Parse a probe file. Blank lines are skipped; a malformed line is an error
/// naming its line number.
pub fn read_records(reader: impl std::io::BufRead) -> std::io::Result<Vec<ProbeRecord>> {
    let mut records = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let record: ProbeRecord = serde_json::from_str(&line).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("line {}: {error}", index + 1),
            )
        })?;
        records.push(record);
    }
    Ok(records)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DivergenceTally {
    pub count: u64,
    pub resent_tokens: u64,
}

/// Totals for one provider, endpoint and model. Token totals cover requests
/// that succeeded and reported input tokens.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GroupSummary {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    pub sessions: u64,
    pub requests: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub expected_cached_tokens: u64,
    pub resent_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// Cached share of input: what the provider billed at the cached rate.
    pub hit_pct: Option<f64>,
    /// Reusable share of input: the ceiling the request shapes allow.
    pub reusable_pct: Option<f64>,
    /// Cached over reusable: how much of that ceiling the provider served.
    /// Above 100 when the provider held a prefix from an earlier run.
    pub capture_pct: Option<f64>,
    /// Resent share of input: billed again because the prefix changed.
    pub resent_pct: Option<f64>,
    pub relations: BTreeMap<String, u64>,
    pub verdicts: BTreeMap<String, u64>,
    /// Divergences by the kind of the first segment that stopped matching.
    pub divergences: BTreeMap<String, DivergenceTally>,
    /// Misses and partial hits whose reusable prefix had been idle for five
    /// minutes or longer, which points at expiry rather than request shape.
    pub stale_misses: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProbeSummary {
    pub schema: String,
    pub groups: Vec<GroupSummary>,
}

fn percent(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| (part as f64 / whole as f64 * 1000.0).round() / 10.0)
}

pub fn summarize(records: &[ProbeRecord]) -> ProbeSummary {
    let mut groups: BTreeMap<PoolKey, (GroupSummary, BTreeSet<&str>)> = BTreeMap::new();
    for record in records {
        let (group, sessions) = groups
            .entry((
                record.provider.clone(),
                record.endpoint.clone(),
                record.model.clone(),
            ))
            .or_insert_with(|| {
                (
                    GroupSummary {
                        provider: record.provider.clone(),
                        endpoint: record.endpoint.clone(),
                        model: record.model.clone(),
                        ..GroupSummary::default()
                    },
                    BTreeSet::new(),
                )
            });
        sessions.insert(&record.session_id);
        group.requests += 1;
        *group
            .relations
            .entry(record.relation.as_str().into())
            .or_insert(0) += 1;
        *group
            .verdicts
            .entry(record.verdict.as_str().into())
            .or_insert(0) += 1;
        if let Some(divergence) = &record.divergence {
            let tally = group
                .divergences
                .entry(divergence.kind.clone())
                .or_default();
            tally.count += 1;
            tally.resent_tokens += record.resent_tokens;
        }
        if matches!(record.verdict, Verdict::Miss | Verdict::Partial)
            && record.idle_ms.is_some_and(|idle| idle >= STALE_IDLE_MS)
        {
            group.stale_misses += 1;
        }
        if record.ok && record.input_tokens > 0 {
            group.input_tokens += record.input_tokens;
            group.cached_input_tokens += record.cached_input_tokens;
            group.expected_cached_tokens += record.expected_cached_tokens;
            group.resent_tokens += record.resent_tokens;
            group.output_tokens += record.output_tokens;
            group.reasoning_tokens += record.reasoning_tokens;
        }
    }
    let groups = groups
        .into_values()
        .map(|(mut group, sessions)| {
            group.sessions = sessions.len() as u64;
            group.hit_pct = percent(group.cached_input_tokens, group.input_tokens);
            group.reusable_pct = percent(group.expected_cached_tokens, group.input_tokens);
            group.capture_pct = percent(group.cached_input_tokens, group.expected_cached_tokens);
            group.resent_pct = percent(group.resent_tokens, group.input_tokens);
            group
        })
        .collect();
    ProbeSummary {
        schema: "wisp.cache-probe-summary.v1".into(),
        groups,
    }
}

pub fn render_markdown(summary: &ProbeSummary) -> String {
    use std::fmt::Write as _;

    fn pct(value: Option<f64>) -> String {
        value.map_or_else(|| "n/a".into(), |value| format!("{value:.1}%"))
    }
    fn counts(counts: &BTreeMap<String, u64>) -> String {
        if counts.is_empty() {
            return "none".into();
        }
        counts
            .iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    let mut out = String::new();
    if summary.groups.is_empty() {
        out.push_str("No cache probe records.\n");
        return out;
    }
    for group in &summary.groups {
        let _ = writeln!(
            out,
            "## {} · {} · {}\n",
            group.provider, group.endpoint, group.model
        );
        let _ = writeln!(
            out,
            "| Requests | Sessions | Input tokens | Cached | Hit | Reusable | Captured | Resent |"
        );
        let _ = writeln!(out, "|---|---|---|---|---|---|---|---|");
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} ({}) |\n",
            group.requests,
            group.sessions,
            group.input_tokens,
            group.cached_input_tokens,
            pct(group.hit_pct),
            pct(group.reusable_pct),
            pct(group.capture_pct),
            group.resent_tokens,
            pct(group.resent_pct),
        );
        let _ = writeln!(out, "- Relations: {}", counts(&group.relations));
        let _ = writeln!(out, "- Verdicts: {}", counts(&group.verdicts));
        if group.stale_misses > 0 {
            let _ = writeln!(
                out,
                "- Misses after 5 minutes idle or longer: {}",
                group.stale_misses
            );
        }
        if !group.divergences.is_empty() {
            let _ = writeln!(out, "\n| Diverged at | Requests | Resent tokens |");
            let _ = writeln!(out, "|---|---|---|");
            for (kind, tally) in &group.divergences {
                let _ = writeln!(
                    out,
                    "| {kind} | {} | {} |",
                    tally.count, tally.resent_tokens
                );
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Clone, Default)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedSink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn lineage(session: &str) -> Lineage {
        Lineage {
            session_id: session.into(),
            provider: "openai-compatible".into(),
            endpoint: "api.example.com".into(),
            model: "model-a".into(),
        }
    }

    /// About 400 bytes of body per message, so token figures are easy to read.
    fn message(role: &str, text: &str) -> Value {
        json!({"role": role, "content": format!("{text} {}", "x".repeat(380))})
    }

    fn chat(tools: &[&str], messages: &[Value]) -> Vec<Segment> {
        let tools: Vec<Value> = tools
            .iter()
            .map(|name| json!({"type": "function", "function": {"name": name}}))
            .collect();
        chat_segments(&json!({"tools": tools, "messages": messages}))
    }

    fn usage(input: u64, cached: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: 10,
            reasoning_tokens: 0,
            cached_input_tokens: cached,
        }
    }

    fn send(
        probe: &CacheProbe,
        session: &str,
        segments: Vec<Segment>,
        usage: &Usage,
        at: u64,
    ) -> ProbeRecord {
        let pending = probe.begin_at(&lineage(session), segments, at);
        probe.finish_at(pending, Ok(usage), at + 100)
    }

    #[test]
    fn a_request_that_starts_with_the_previous_one_is_wholly_reusable() {
        let probe = CacheProbe::new(std::io::sink());
        let first = vec![message("system", "rules"), message("user", "question one")];
        let mut second = first.clone();
        second.push(message("assistant", "answer one"));
        second.push(message("user", "question two"));

        let cold = send(&probe, "s1", chat(&["read"], &first), &usage(2_000, 0), 0);
        assert_eq!(cold.relation, Relation::First);
        assert_eq!(cold.verdict, Verdict::Cold);
        assert_eq!(cold.request, 1);

        let segments = chat(&["read"], &second);
        let warm = send(&probe, "s1", segments, &usage(4_000, 1_900), 1_000);
        assert_eq!(warm.relation, Relation::Extends);
        assert_eq!(warm.request, 2);
        assert_eq!(warm.divergence, None);
        assert_eq!(warm.reusable_prefix_bytes, cold.request_bytes);
        assert_eq!(warm.session_prefix_bytes, cold.request_bytes);
        assert_eq!(warm.reusable_from, PrefixSource::Session);
        assert_eq!(warm.idle_ms, Some(900));
        assert_eq!(
            warm.expected_cached_tokens,
            4_000 * cold.request_bytes / warm.request_bytes
        );
        assert_eq!(warm.resent_tokens, 0);
        assert_eq!(warm.verdict, Verdict::Hit);
    }

    #[test]
    fn verdict_compares_cached_tokens_with_the_reusable_prefix() {
        let first = vec![message("system", "rules"), message("user", "one")];
        let mut second = first.clone();
        second.push(message("user", "two"));
        let verdict = |input: u64, cached: u64| {
            let probe = CacheProbe::new(std::io::sink());
            send(&probe, "s1", chat(&[], &first), &usage(input, 0), 0);
            send(&probe, "s1", chat(&[], &second), &usage(input, cached), 10).verdict
        };
        // Two thirds of the body is reusable: 4,000 of 6,000 tokens.
        assert_eq!(verdict(6_000, 3_900), Verdict::Hit);
        assert_eq!(verdict(6_000, 2_000), Verdict::Partial);
        assert_eq!(verdict(6_000, 0), Verdict::Miss);
        // 600 reusable tokens are below what providers cache at all.
        assert_eq!(verdict(900, 0), Verdict::TooSmall);
        assert_eq!(verdict(0, 0), Verdict::Unreported);
    }

    #[test]
    fn context_inserted_before_old_messages_is_reported_as_resent() {
        let probe = CacheProbe::new(std::io::sink());
        let system = message("system", "rules");
        let question = message("user", "question one");
        let answer = message("assistant", "answer one");
        // Turn 1 carries a per-turn block in front of its user message; turn 2
        // drops it and puts a new one in front of its own.
        let turn_one = vec![
            system.clone(),
            message("user", "context A"),
            question.clone(),
        ];
        let turn_two = vec![
            system.clone(),
            question.clone(),
            answer.clone(),
            message("user", "context B"),
            message("user", "question two"),
        ];
        send(&probe, "s1", chat(&[], &turn_one), &usage(3_000, 0), 0);
        let segments = chat(&[], &turn_two);
        let record = send(&probe, "s1", segments, &usage(5_000, 1_000), 10);

        assert_eq!(record.relation, Relation::Diverges);
        let divergence = record.divergence.expect("divergence");
        assert_eq!(divergence.segment, 1);
        assert_eq!(divergence.kind, "user");
        assert_eq!(divergence.parent_kind, "user");
        let question_bytes = Segment::new("user", &question).bytes;
        assert_eq!(divergence.resent_bytes, question_bytes);
        assert_eq!(
            divergence.dropped_bytes,
            Segment::new("user", &message("user", "context A")).bytes + question_bytes
        );
        // Only the system prompt is still a shared prefix.
        assert_eq!(
            record.reusable_prefix_bytes,
            Segment::new("system", &system).bytes
        );
        assert_eq!(
            record.resent_tokens,
            5_000 * question_bytes / record.request_bytes
        );
    }

    #[test]
    fn a_changed_tool_list_diverges_at_the_tool() {
        let probe = CacheProbe::new(std::io::sink());
        let messages = vec![message("system", "rules"), message("user", "one")];
        send(
            &probe,
            "s1",
            chat(&["read", "write"], &messages),
            &usage(3_000, 0),
            0,
        );
        let segments = chat(&["read", "search", "write"], &messages);
        let record = send(&probe, "s1", segments, &usage(3_200, 0), 10);

        assert_eq!(record.relation, Relation::Diverges);
        let divergence = record.divergence.expect("divergence");
        assert_eq!(divergence.segment, 1);
        assert_eq!(divergence.kind, "tool");
        // Everything behind the new tool was sent before and is billed again.
        assert_eq!(divergence.resent_bytes, divergence.dropped_bytes);
    }

    #[test]
    fn a_side_call_in_the_same_session_does_not_break_the_conversation() {
        let probe = CacheProbe::new(std::io::sink());
        let first = vec![message("system", "rules"), message("user", "one")];
        let side = vec![
            message("system", "suggest follow-ups"),
            message("user", "one"),
        ];
        let mut second = first.clone();
        second.push(message("assistant", "answer"));
        second.push(message("user", "two"));

        send(&probe, "s1", chat(&["read"], &first), &usage(2_000, 0), 0);
        let side_record = send(&probe, "s1", chat(&[], &side), &usage(900, 0), 10);
        assert_eq!(side_record.relation, Relation::Unrelated);
        assert_eq!(side_record.verdict, Verdict::Cold);

        let segments = chat(&["read"], &second);
        let record = send(&probe, "s1", segments, &usage(4_000, 2_000), 20);
        assert_eq!(record.relation, Relation::Extends);
        assert_eq!(record.request, 3);
    }

    #[test]
    fn a_request_matching_an_older_one_is_judged_against_the_latest() {
        let probe = CacheProbe::new(std::io::sink());
        let first = vec![message("system", "rules"), message("user", "one")];
        let mut second = first.clone();
        second.push(message("assistant", "answer"));
        // Drops the answer the provider has already cached.
        let mut third = first.clone();
        third.push(message("user", "two"));

        send(&probe, "s1", chat(&[], &first), &usage(2_000, 0), 0);
        send(&probe, "s1", chat(&[], &second), &usage(3_000, 2_000), 10);
        let record = send(&probe, "s1", chat(&[], &third), &usage(3_000, 2_000), 20);
        assert_eq!(record.relation, Relation::Diverges);
        assert_eq!(record.divergence.expect("divergence").kind, "user");
    }

    #[test]
    fn another_session_supplies_the_shared_system_prompt() {
        let probe = CacheProbe::new(std::io::sink());
        let system = message("system", "rules");
        send(
            &probe,
            "s1",
            chat(&["read"], &[system.clone(), message("user", "one")]),
            &usage(2_000, 0),
            0,
        );
        let record = send(
            &probe,
            "s2",
            chat(&["read"], &[system.clone(), message("user", "other")]),
            &usage(2_000, 1_000),
            50,
        );
        assert_eq!(record.relation, Relation::First);
        assert_eq!(record.request, 1);
        assert_eq!(record.reusable_from, PrefixSource::OtherSession);
        assert!(record.reusable_prefix_bytes > Segment::new("system", &system).bytes);
        assert_eq!(record.session_prefix_bytes, 0);
    }

    #[test]
    fn a_failed_request_is_recorded_and_not_reused() {
        let probe = CacheProbe::new(std::io::sink());
        let messages = vec![message("system", "rules"), message("user", "one")];
        let pending = probe.begin_at(&lineage("s1"), chat(&[], &messages), 0);
        let failed = probe.finish_at(
            pending,
            Err(&LlmError::Api {
                status: 429,
                body: "slow down".into(),
            }),
            5,
        );
        assert!(!failed.ok);
        assert_eq!(failed.error.as_deref(), Some("api_429"));
        assert_eq!(failed.verdict, Verdict::Failed);

        let retry = send(&probe, "s1", chat(&[], &messages), &usage(2_000, 0), 10);
        assert_eq!(retry.relation, Relation::First);
        assert_eq!(retry.request, 2);
        assert_eq!(retry.reusable_prefix_bytes, 0);
    }

    #[test]
    fn requests_to_another_model_share_nothing() {
        let probe = CacheProbe::new(std::io::sink());
        let messages = vec![message("system", "rules"), message("user", "one")];
        send(&probe, "s1", chat(&[], &messages), &usage(2_000, 0), 0);
        let mut other = lineage("s1");
        other.model = "model-b".into();
        let pending = probe.begin_at(&other, chat(&[], &messages), 10);
        let record = probe.finish_at(pending, Ok(&usage(2_000, 0)), 20);
        assert_eq!(record.relation, Relation::First);
        assert_eq!(record.verdict, Verdict::Cold);
    }

    #[test]
    fn many_side_calls_do_not_evict_the_conversation() {
        let probe = CacheProbe::new(std::io::sink());
        let mut history = vec![message("system", "rules"), message("user", "turn 0")];
        send(&probe, "s1", chat(&[], &history), &usage(2_000, 0), 0);
        for turn in 1..=4_u64 {
            for call in 0..3 {
                let side = vec![message("system", &format!("side {turn} {call}"))];
                send(&probe, "s1", chat(&[], &side), &usage(500, 0), turn * 10);
            }
            history.push(message("assistant", &format!("answer {turn}")));
            history.push(message("user", &format!("turn {turn}")));
            let record = send(
                &probe,
                "s1",
                chat(&[], &history),
                &usage(4_000, 3_000),
                turn * 10 + 5,
            );
            assert_eq!(record.relation, Relation::Extends, "turn {turn}");
        }
    }

    #[test]
    fn chat_segments_put_tools_before_messages() {
        let body = json!({
            "model": "m",
            "tools": [{"type": "function", "function": {"name": "read"}}],
            "messages": [
                {"role": "system", "content": "rules"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c1"}]},
                {"role": "tool", "tool_call_id": "c1", "content": "ok"},
            ],
        });
        let kinds: Vec<&str> = chat_segments(&body).iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            ["tool", "system", "user", "assistant", "tool_result"]
        );
    }

    #[test]
    fn anthropic_segments_follow_blocks_across_a_merged_user_message() {
        let tool_result = json!({"type": "tool_result", "tool_use_id": "c1", "content": "ok"});
        let before = json!({
            "system": "rules",
            "tools": [{"name": "read"}],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "c1"}]},
                {"role": "user", "content": [tool_result.clone()]},
            ],
        });
        // The next user text is merged into the message holding the result.
        let after = json!({
            "system": "rules",
            "tools": [{"name": "read"}],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "c1"}]},
                {"role": "user", "content": [tool_result, {"type": "text", "text": "next"}]},
            ],
        });
        let before = anthropic_segments(&before);
        let after = anthropic_segments(&after);
        let kinds: Vec<&str> = after.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            ["tool", "system", "user", "assistant", "tool_result", "user"]
        );
        assert_eq!(common_prefix(&before, &after).0, before.len());
    }

    #[test]
    fn responses_segments_cover_instructions_and_input_items() {
        let body = json!({
            "instructions": "rules",
            "tools": [{"type": "function", "name": "read"}],
            "input": [
                {"role": "user", "content": "hi"},
                {"type": "function_call", "call_id": "c1", "name": "read"},
                {"type": "function_call_output", "call_id": "c1", "output": "ok"},
                {"role": "assistant", "content": "done"},
            ],
        });
        let kinds: Vec<&str> = responses_segments(&body).iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                "tool",
                "system",
                "user",
                "assistant",
                "tool_result",
                "assistant"
            ]
        );
    }

    #[test]
    fn endpoint_label_keeps_host_and_explicit_port() {
        assert_eq!(
            endpoint_label("https://api.deepseek.com/v1"),
            "api.deepseek.com"
        );
        assert_eq!(endpoint_label("http://127.0.0.1:8317/v1"), "127.0.0.1:8317");
        assert_eq!(endpoint_label("not a url"), "not a url");
    }

    #[test]
    fn records_round_trip_through_the_file_and_summarize() {
        let sink = SharedSink::default();
        let probe = CacheProbe::new(sink.clone());
        let system = message("system", "rules");
        let question = message("user", "question one");
        let turn_one = vec![
            system.clone(),
            message("user", "context A"),
            question.clone(),
        ];
        let mut turn_one_round_two = turn_one.clone();
        turn_one_round_two.push(message("assistant", "answer one"));
        let turn_two = vec![
            system,
            question,
            message("assistant", "answer one"),
            message("user", "question two"),
        ];

        let mut written = vec![
            send(&probe, "s1", chat(&[], &turn_one), &usage(3_000, 0), 0),
            send(
                &probe,
                "s1",
                chat(&[], &turn_one_round_two),
                &usage(4_000, 3_000),
                1_000,
            ),
            // The next turn drops the per-turn block, so the first turn is
            // billed again.
            send(
                &probe,
                "s1",
                chat(&[], &turn_two),
                &usage(4_000, 0),
                400_000,
            ),
        ];
        let pending = probe.begin_at(&lineage("s2"), chat(&[], &turn_two), 400_500);
        written.push(probe.finish_at(pending, Err(&LlmError::Incomplete), 400_600));

        let bytes = sink.0.lock().unwrap().clone();
        let read = read_records(std::io::Cursor::new(bytes)).expect("records");
        assert_eq!(read, written);

        let summary = summarize(&read);
        assert_eq!(summary.groups.len(), 1);
        let group = &summary.groups[0];
        assert_eq!(group.requests, 4);
        assert_eq!(group.sessions, 2);
        assert_eq!(group.input_tokens, 11_000);
        assert_eq!(group.cached_input_tokens, 3_000);
        assert_eq!(group.hit_pct, Some(27.3));
        assert_eq!(group.relations["first"], 2);
        assert_eq!(group.relations["extends"], 1);
        assert_eq!(group.relations["diverges"], 1);
        assert_eq!(group.verdicts["cold"], 1);
        assert_eq!(group.verdicts["hit"], 1);
        assert_eq!(group.verdicts["failed"], 1);
        assert_eq!(group.divergences["user"].count, 1);
        assert_eq!(
            group.divergences["user"].resent_tokens,
            read[2].resent_tokens
        );
        assert!(read[2].resent_tokens > 0);
        assert_eq!(group.resent_tokens, read[2].resent_tokens);
        assert_eq!(
            group.expected_cached_tokens,
            read[1].expected_cached_tokens + read[2].expected_cached_tokens
        );

        let markdown = render_markdown(&summary);
        assert!(markdown.contains("## openai-compatible · api.example.com · model-a"));
        assert!(markdown.contains("| 4 | 2 | 11000 | 3000 | 27.3% |"));
        assert!(markdown.contains("| user | 1 |"));
    }

    #[test]
    fn stale_misses_count_reusable_prefixes_left_idle() {
        let probe = CacheProbe::new(std::io::sink());
        let first = vec![message("system", "rules"), message("user", "one")];
        let mut second = first.clone();
        second.push(message("user", "two"));
        let mut third = second.clone();
        third.push(message("user", "three"));
        let records = vec![
            send(&probe, "s1", chat(&[], &first), &usage(6_000, 0), 0),
            send(&probe, "s1", chat(&[], &second), &usage(6_000, 0), 1_000),
            send(&probe, "s1", chat(&[], &third), &usage(6_000, 0), 600_000),
        ];
        assert_eq!(records[1].verdict, Verdict::Miss);
        assert_eq!(records[2].verdict, Verdict::Miss);
        assert_eq!(summarize(&records).groups[0].stale_misses, 1);
    }

    #[test]
    fn malformed_probe_lines_name_their_line() {
        let error = read_records(std::io::Cursor::new("\n{not json}\n")).unwrap_err();
        assert!(error.to_string().starts_with("line 2:"), "{error}");
    }

    struct FakeProvider {
        usage: Usage,
        fail: bool,
    }

    impl WireShape for FakeProvider {
        fn cache_segments(&self, messages: &[Message], _: &[ToolSchema]) -> Vec<Segment> {
            chat_segments(&json!({ "messages": messages }))
        }
    }

    #[async_trait]
    impl Provider for FakeProvider {
        fn name(&self) -> &str {
            "fake"
        }
        fn model(&self) -> &str {
            "fake-model"
        }
        async fn complete(&self, _: &[Message], _: &[ToolSchema]) -> Result<Completion> {
            if self.fail {
                return Err(LlmError::Incomplete);
            }
            Ok(Completion {
                content: "ok".into(),
                usage: self.usage.clone(),
                ..Completion::default()
            })
        }
        async fn stream(
            &self,
            messages: &[Message],
            tools: &[ToolSchema],
            _: &mut dyn StreamSink,
        ) -> Result<Completion> {
            self.complete(messages, tools).await
        }
    }

    fn fixed(role: crate::Role, text: &str) -> Message {
        Message {
            role,
            content: crate::Content::text(text),
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            reasoning: None,
            ts: 0,
            model_name: None,
        }
    }

    #[tokio::test]
    async fn an_attached_probe_records_complete_and_stream_calls() {
        let sink = SharedSink::default();
        let probe = Arc::new(CacheProbe::new(sink.clone()));
        let provider = attach(
            FakeProvider {
                usage: usage(100, 40),
                fail: false,
            },
            Some(probe.clone()),
            "frame-1".into(),
            "localhost".into(),
        );
        assert_eq!(provider.name(), "fake");
        assert_eq!(provider.model(), "fake-model");

        let mut history = vec![fixed(crate::Role::User, "one")];
        provider.complete(&history, &[]).await.expect("complete");
        history.push(fixed(crate::Role::Assistant, "ok"));
        history.push(fixed(crate::Role::User, "two"));
        provider
            .stream(&history, &[], &mut crate::NullSink)
            .await
            .expect("stream");

        let failing = attach(
            FakeProvider {
                usage: Usage::default(),
                fail: true,
            },
            Some(probe),
            "frame-1".into(),
            "localhost".into(),
        );
        assert!(failing.complete(&history, &[]).await.is_err());

        let bytes = sink.0.lock().unwrap().clone();
        let records = read_records(std::io::Cursor::new(bytes)).expect("records");
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].session_id, "frame-1");
        assert_eq!(records[0].provider, "fake");
        assert_eq!(records[0].endpoint, "localhost");
        assert_eq!(records[0].model, "fake-model");
        assert_eq!(records[0].relation, Relation::First);
        assert_eq!(records[0].cached_input_tokens, 40);
        // A second provider built for the same conversation continues it.
        assert_eq!(records[1].relation, Relation::Extends);
        assert_eq!(records[1].request, 2);
        assert_eq!(records[2].relation, Relation::Extends);
        assert_eq!(records[2].verdict, Verdict::Failed);
        assert_eq!(records[2].error.as_deref(), Some("incomplete"));
    }

    #[test]
    fn without_a_probe_the_provider_is_returned_unwrapped() {
        let provider = attach(
            FakeProvider {
                usage: Usage::default(),
                fail: false,
            },
            None,
            "frame-1".into(),
            "localhost".into(),
        );
        assert_eq!(provider.name(), "fake");
    }
}
