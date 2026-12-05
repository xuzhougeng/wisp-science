//! What the model is sent, as its dialog words it. The host reads the
//! conversation's saved working set; this only says what is in it.
use crate::i18n::tr;
use wisp_server::desktop::{
    ContextToolDetail, ContextUsage, ModelRowKind, ModelView, ModelViewRow, SentContext, TokenUsage,
};

use crate::controls::{compact, context_percent};

/// A line longer than this is cut in its row, so the row opens.
const ONE_LINE: usize = 90;
/// Characters to a token, for an estimate that says it is one.
const CHARS_PER_TOKEN: usize = 4;

pub const PANEL_GEOMETRY: &str = "gpui_model_view_geometry";

/// Window-local logical pixels. Saved geometry never controls which data is read.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            x: 12.,
            y: 48.,
            w: 640.,
            h: 480.,
        }
    }
}

impl Geometry {
    fn valid(self) -> bool {
        [self.x, self.y, self.w, self.h]
            .into_iter()
            .all(f32::is_finite)
            && self.w > 0.
            && self.h > 0.
    }

    pub fn fit(self, viewport: [f32; 2]) -> Self {
        let rect = if self.valid() { self } else { Self::default() };
        let width = viewport[0].max(1.);
        let height = viewport[1].max(1.);
        let left = 12f32.min(width / 4.);
        let top = 48f32.min(height / 4.);
        let max_w = (width - 2. * left).max(1.);
        let max_h = (height - top - 12.).max(1.);
        let w = rect.w.clamp(360f32.min(max_w), max_w);
        let h = rect.h.clamp(260f32.min(max_h), max_h);
        Self {
            x: rect.x.clamp(left, (width - left - w).max(left)),
            y: rect.y.clamp(top, (height - 12. - h).max(top)),
            w,
            h,
        }
    }

    pub fn moved(self, delta: [f32; 2], resize: bool, viewport: [f32; 2]) -> Self {
        if resize {
            Self {
                w: (self.w + delta[0])
                    .max(1.)
                    .min((viewport[0] - 12. - self.x).max(1.)),
                h: (self.h + delta[1])
                    .max(1.)
                    .min((viewport[1] - 12. - self.y).max(1.)),
                ..self
            }
            .fit(viewport)
        } else {
            Self {
                x: self.x + delta[0],
                y: self.y + delta[1],
                ..self
            }
            .fit(viewport)
        }
    }
}

#[derive(Clone, Default)]
pub struct Placement {
    pub floating: bool,
    saved: Option<Geometry>,
    touched: bool,
}

impl Placement {
    pub fn restore(&mut self, value: Option<&str>) {
        // A late preference read cannot undo the user's current gesture.
        if !self.touched {
            self.saved = value
                .and_then(|value| serde_json::from_str::<Geometry>(value).ok())
                .filter(|rect| rect.valid());
        }
    }

    pub fn encode(&self) -> Option<String> {
        self.saved
            .and_then(|rect| serde_json::to_string(&rect).ok())
    }

    pub fn dock(&mut self) {
        self.floating = false;
        self.touched = true;
    }

    pub fn place(&mut self, rect: Geometry) {
        self.saved = Some(rect);
        self.floating = true;
        self.touched = true;
    }

    pub fn bounds(&self, viewport: [f32; 2], anchor: Option<Geometry>) -> Geometry {
        let rect = self.saved.unwrap_or_default().fit(viewport);
        if self.floating {
            return rect;
        }
        let (right, bottom) = anchor.map_or((viewport[0] - 12., viewport[1] - 84.), |anchor| {
            (anchor.x + anchor.w, anchor.y - 8.)
        });
        Geometry {
            x: right - rect.w,
            y: bottom - rect.h,
            ..rect
        }
        .fit(viewport)
    }
}

/// A load belongs to one opening of the panel and one selection generation.
/// Reopening A after B, or closing and reopening A, cannot accept A's old reply.
#[derive(Default)]
pub struct Request {
    generation: u64,
}

impl Request {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn ticket(&self) -> u64 {
        self.generation
    }

    pub fn accepts(&self, ticket: u64, selected: bool, open: bool) -> bool {
        self.generation == ticket && selected && open
    }
}

pub fn epoch_line(view: &ModelView) -> Option<String> {
    if view.acp || view.epoch <= 0 {
        return None;
    }
    Some(crate::i18n::fill(
        if view.compacted {
            tr("Context version {} · instructions + summary + {} retained turns")
        } else {
            tr("Context version {} · instructions + {} retained turns")
        },
        &[&view.epoch, &view.kept_turns],
    ))
}

fn usage_snapshot(view: &ModelView) -> wisp_dto::ContextUsageSnapshot {
    let usage = view.sent.as_ref().map_or(view.breakdown, |sent| sent.usage);
    wisp_dto::ContextUsageSnapshot {
        used: usage.total(),
        max: view
            .sent
            .as_ref()
            .map_or(view.context_window, |sent| sent.max_context),
        breakdown: Some(wisp_dto::ContextUsage {
            system_prompt: usage.system_prompt,
            tool_definitions: usage.tool_definitions,
            rules: usage.rules,
            skills: usage.skills,
            mcp_dynamic_tools: usage.mcp_dynamic_tools,
            subagent_definitions: usage.subagent_definitions,
            conversation: usage.conversation,
        }),
        estimated: true,
    }
}

pub fn health(view: &ModelView) -> wisp_dto::context_health::SessionHealthReport {
    wisp_dto::context_health::session_health(
        if view.acp {
            0
        } else {
            u64::try_from(view.epoch).unwrap_or(0)
        },
        &view.epochs,
        &usage_snapshot(view),
    )
}

pub fn health_line(view: &ModelView) -> Option<String> {
    use wisp_dto::context_health::SessionHealth;
    let report = health(view);
    if report.compactions == 0 {
        return None;
    }
    let level = match report.level {
        SessionHealth::Ok => tr("OK"),
        SessionHealth::SplitSoon => tr("consider splitting soon"),
        SessionHealth::SplitNow => tr("split now"),
    };
    Some(match report.latest_freed {
        Some(freed) => crate::i18n::fill(
            tr("Context health: {} · compacted {} times · last freed {}%"),
            &[&level, &report.compactions, &format!("{:.0}", freed * 100.)],
        ),
        None => crate::i18n::fill(
            tr("Context health: {} · compacted {} times"),
            &[&level, &report.compactions],
        ),
    })
}

pub fn nudge(view: &ModelView) -> Option<&'static str> {
    if view.acp {
        return None;
    }
    let snapshot = usage_snapshot(view);
    if wisp_dto::context_health::is_danger(snapshot.used, snapshot.max) {
        Some(tr(
            "The context is nearly full. Compact it, start a new conversation, or hand off a summary.",
        ))
    } else if health(view).level != wisp_dto::context_health::SessionHealth::Ok {
        Some(tr(
            "Compaction is freeing less space. Consider a new conversation or hand off a summary.",
        ))
    } else {
        None
    }
}

fn tokens(chars: usize) -> String {
    // Anything that is sent costs at least a token.
    compact(chars.div_ceil(CHARS_PER_TOKEN).max(1) as u64)
}

/// The line under the title: how much is sent, and whether it is the
/// whole conversation.
pub fn summary(view: &ModelView) -> String {
    if view.rows.is_empty() {
        return tr("Nothing has been sent in this conversation yet.").into();
    }
    let size = crate::i18n::fill(
        tr("{} messages, about {} tokens by length."),
        &[&view.rows.len(), &tokens(view.chars)],
    );
    if view.compacted {
        crate::i18n::fill(
            tr(
                "{} Older turns have been replaced by a summary: the transcript still shows them, the model no longer reads them.",
            ),
            &[&size],
        )
    } else {
        crate::i18n::fill(
            tr("{} Everything in the transcript is still sent."),
            &[&size],
        )
    }
}

/// Who a row is from, as its label.
pub fn label(row: &ModelViewRow) -> String {
    match row.kind {
        ModelRowKind::System => tr("Instructions").into(),
        ModelRowKind::Summary => tr("Summary").into(),
        ModelRowKind::User => tr("You").into(),
        ModelRowKind::Assistant => "Wisp".into(),
        ModelRowKind::Tool => match row.tool.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => name.to_owned(),
            None => tr("Tool").into(),
        },
    }
}

/// A row's one line: the first line of what was said, or which tools were
/// asked for when nothing was said.
pub fn line(row: &ModelViewRow) -> String {
    let first = row
        .text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    match (first.is_empty(), row.calls.is_empty()) {
        (false, true) => first.to_owned(),
        (false, false) => format!("{first} → {}", row.calls.join(", ")),
        (true, false) => crate::i18n::fill(tr("Asks for {}"), &[&row.calls.join(", ")]),
        (true, true) => String::new(),
    }
}

/// A row's share: about how many tokens, and how much of the whole.
/// The working set by kind, as the WebView's context usage names them, in
/// its order: each kind that holds anything, with its estimated tokens and
/// its share of them all.
pub fn by_kind(view: &ModelView) -> Vec<(&'static str, usize, usize)> {
    let split = &view.breakdown;
    let kinds = [
        (tr("System prompt"), split.system_prompt),
        (tr("Rules"), split.rules),
        (tr("Skills"), split.skills),
        (tr("Sub-agent definitions"), split.subagent_definitions),
        (tr("Conversation"), split.conversation),
    ];
    let all: usize = kinds.iter().map(|(_, tokens)| tokens).sum();
    kinds
        .into_iter()
        .filter(|(_, tokens)| *tokens > 0)
        .map(|(name, tokens)| (name, tokens, (tokens * 100 + all / 2) / all.max(1)))
        .collect()
}

/// A kind of what the latest request was made of, as the WebView's
/// context usage names and orders them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    SystemPrompt,
    ToolDefinitions,
    Rules,
    Skills,
    DynamicTools,
    SubagentDefinitions,
    Conversation,
}

impl Sent {
    pub const ALL: [Sent; 7] = [
        Sent::SystemPrompt,
        Sent::ToolDefinitions,
        Sent::Rules,
        Sent::Skills,
        Sent::DynamicTools,
        Sent::SubagentDefinitions,
        Sent::Conversation,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Sent::SystemPrompt => tr("System prompt"),
            Sent::ToolDefinitions => tr("Tool definitions"),
            Sent::Rules => tr("Rules"),
            Sent::Skills => tr("Skills"),
            Sent::DynamicTools => tr("MCP & dynamic tools"),
            Sent::SubagentDefinitions => tr("Sub-agent definitions"),
            Sent::Conversation => tr("Conversation"),
        }
    }

    fn tokens(self, usage: &ContextUsage) -> usize {
        match self {
            Sent::SystemPrompt => usage.system_prompt,
            Sent::ToolDefinitions => usage.tool_definitions,
            Sent::Rules => usage.rules,
            Sent::Skills => usage.skills,
            Sent::DynamicTools => usage.mcp_dynamic_tools,
            Sent::SubagentDefinitions => usage.subagent_definitions,
            Sent::Conversation => usage.conversation,
        }
    }
}

/// What one kind of the latest request holds, as its row opens to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds<'a> {
    /// Tools, one by one, with what the model reads about each.
    Tools(&'a [ContextToolDetail]),
    Text(&'a str),
    /// The conversation is the rows below; nothing else to open.
    Nothing,
}

/// What `kind` holds in the latest request.
pub fn holds(sent: &SentContext, kind: Sent) -> Holds<'_> {
    let details = &sent.details;
    match kind {
        Sent::SystemPrompt => Holds::Text(&details.system_prompt),
        Sent::ToolDefinitions => Holds::Tools(&details.tool_definitions),
        Sent::Rules => Holds::Text(&details.rules),
        Sent::Skills => Holds::Text(&details.skills),
        Sent::DynamicTools => Holds::Tools(&details.mcp_dynamic_tools),
        Sent::SubagentDefinitions => Holds::Tools(&details.subagent_definitions),
        Sent::Conversation => Holds::Nothing,
    }
}

/// Whether a kind's row opens: it holds text or tools to read.
pub fn sent_opens(sent: &SentContext, kind: Sent) -> bool {
    match holds(sent, kind) {
        Holds::Tools(tools) => !tools.is_empty(),
        Holds::Text(text) => !text.trim().is_empty(),
        Holds::Nothing => false,
    }
}

/// The latest request kind by kind, every kind in the WebView's order,
/// with its tokens and its share of the context window (of the request,
/// when the window is not known or is smaller), as the WebView's bar
/// measures them.
pub fn sent_kinds(sent: &SentContext) -> Vec<(Sent, usize, usize)> {
    let all = sent.max_context.max(sent.usage.total()).max(1);
    Sent::ALL
        .into_iter()
        .map(|kind| {
            let tokens = kind.tokens(&sent.usage);
            (
                kind,
                tokens,
                ((tokens as u128 * 100 + all as u128 / 2) / all as u128) as usize,
            )
        })
        .collect()
}

/// The line over the kinds: how big the latest request was, and how full
/// it made the context window, as the composer's percentage counts it.
pub fn sent_line(sent: &SentContext) -> String {
    let used = sent.usage.total();
    let full = TokenUsage {
        context_tokens: used,
        max_context: sent.max_context,
        ..Default::default()
    };
    match context_percent(&full) {
        Some(percent) => crate::i18n::fill(
            tr("The latest request to the model: about {} of {} tokens, {}% of its context."),
            &[
                &compact(used as u64),
                &compact(sent.max_context as u64),
                &percent,
            ],
        ),
        None => crate::i18n::fill(
            tr("The latest request to the model: about {} tokens."),
            &[&compact(used as u64)],
        ),
    }
}

/// As much of a kind's text as it opens to, as a row's is cut on the host.
const OPENED_LIMIT: usize = 16_000;

/// A kind's text as it opens: whole, or cut with how much more there is.
pub fn opened_text(text: &str) -> String {
    let mut chars = text.trim_end().chars();
    let kept: String = chars.by_ref().take(OPENED_LIMIT).collect();
    match chars.count() {
        0 => kept,
        more => format!(
            "{kept}\n{}",
            crate::i18n::fill(tr("[… {} more characters]"), &[&more])
        ),
    }
}

/// A tool's line under its kind: the first thing its description says.
pub fn tool_line(tool: &ContextToolDetail) -> &str {
    tool.description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

pub fn share(row: &ModelViewRow, view: &ModelView) -> String {
    let percent = if view.chars == 0 {
        0
    } else {
        (row.chars * 100 + view.chars / 2) / view.chars
    };
    match percent {
        0 => format!("≈{}", tokens(row.chars)),
        percent => format!("≈{} · {percent}%", tokens(row.chars)),
    }
}

/// Whether opening the row shows more than its line does.
pub fn opens(row: &ModelViewRow) -> bool {
    let text = row.text.trim();
    let first = text.lines().next().unwrap_or_default().trim();
    // Nothing said, or one short line that the row already shows whole.
    !text.is_empty() && (text != first || first.chars().count() > ONE_LINE)
}

/// Only a current compaction with no subsequent turn can be undone.
/// Regular pruning need not contain a semantic summary.
pub fn can_undo(view: &ModelView) -> bool {
    !view.acp
        && view.epoch > 0
        && view.epochs.iter().any(|epoch| {
            epoch.epoch == view.epoch as u64
                && epoch.strategy != "recovery"
                && epoch.strategy != wisp_dto::NEW_DISCUSSION_STRATEGY
                && !epoch.has_new_turns
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_geometry_stays_visible_when_moved_resized_or_the_window_shrinks() {
        let rect = Geometry {
            x: 200.,
            y: 100.,
            w: 500.,
            h: 400.,
        };
        assert_eq!(
            rect.moved([-1000., -1000.], false, [1000., 800.]),
            Geometry {
                x: 12.,
                y: 48.,
                ..rect
            }
        );
        assert_eq!(
            rect.moved([2000., 2000.], false, [1000., 800.]),
            Geometry {
                x: 488.,
                y: 388.,
                ..rect
            }
        );
        assert_eq!(
            rect.moved([2000., 2000.], true, [1000., 800.]),
            Geometry {
                w: 788.,
                h: 688.,
                ..rect
            }
        );
        assert_eq!(
            rect.moved([-2000., -2000.], true, [1000., 800.]),
            Geometry {
                w: 360.,
                h: 260.,
                ..rect
            }
        );
        let small = rect.fit([300., 200.]);
        assert_eq!(
            small,
            Geometry {
                x: 12.,
                y: 48.,
                w: 276.,
                h: 140.
            }
        );
        let corrupt = Geometry {
            x: f32::NAN,
            ..rect
        }
        .fit([1000., 800.]);
        assert_eq!(corrupt, Geometry::default());
    }

    #[test]
    fn panel_docking_tracks_the_meter_and_floating_geometry_survives_a_restart() {
        let rect = Geometry {
            x: 120.,
            y: 90.,
            w: 480.,
            h: 300.,
        };
        let mut placement = Placement::default();
        placement.place(rect);
        let saved = placement.encode().unwrap();
        placement.dock();
        let anchor = Geometry {
            x: 800.,
            y: 700.,
            w: 40.,
            h: 20.,
        };
        assert_eq!(
            placement.bounds([1000., 800.], Some(anchor)),
            Geometry {
                x: 360.,
                y: 392.,
                ..rect
            }
        );
        placement.place(rect);
        assert_eq!(placement.bounds([1000., 800.], Some(anchor)), rect);
        let mut restarted = Placement::default();
        restarted.restore(Some(&saved));
        assert!(!restarted.floating);
        assert_eq!(restarted.encode().unwrap(), saved);
        for bad in ["{}", "null", "not json", r#"{"x":0,"y":0,"w":-1,"h":30}"#] {
            let mut invalid = Placement::default();
            invalid.restore(Some(bad));
            assert!(invalid.encode().is_none());
        }
    }

    #[test]
    fn panel_late_preferences_cannot_replace_a_current_move_and_cancel_restores_docking() {
        let mut placement = Placement::default();
        let original = placement.clone();
        let rect = Geometry {
            x: 120.,
            y: 90.,
            w: 480.,
            h: 300.,
        };
        placement.place(rect);
        placement.restore(None);
        assert_eq!(placement.bounds([1000., 800.], None), rect);
        placement = original;
        assert!(!placement.floating);
        assert!(placement.encode().is_none());
        placement.dock();
        placement.restore(Some(&serde_json::to_string(&rect).unwrap()));
        assert!(placement.encode().is_none());
    }

    fn epoch(id: u64, parent: u64, before: u64, after: u64) -> wisp_dto::ContextEpochDto {
        wisp_dto::ContextEpochDto {
            epoch: id,
            parent_epoch: parent,
            strategy: "manual".into(),
            kind: "semantic".into(),
            before_tokens: before,
            after_tokens: after,
            initial_head_seq: 10,
            first_kept_seq: None,
            checkpoint_seq: Some(2),
            ui_event_seq: None,
            has_new_turns: false,
        }
    }

    #[test]
    fn version_and_health_use_the_active_lineage_and_current_working_set() {
        let mut view = ModelView {
            epoch: 2,
            epochs: vec![epoch(1, 0, 1_000, 200), epoch(2, 1, 1_000, 800)],
            kept_turns: 4,
            compacted: true,
            context_window: 1_000,
            breakdown: ContextUsage {
                conversation: 200,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            epoch_line(&view).as_deref(),
            Some("Context version 2 · instructions + summary + 4 retained turns")
        );
        assert_eq!(
            health_line(&view).as_deref(),
            Some("Context health: consider splitting soon · compacted 2 times · last freed 20%")
        );
        assert!(nudge(&view).unwrap().starts_with("Compaction is freeing"));
        // An undo ignores the former head, even if a stale historical row is present.
        view.epoch = 1;
        view.compacted = false;
        assert_eq!(
            epoch_line(&view).as_deref(),
            Some("Context version 1 · instructions + 4 retained turns")
        );
        assert_eq!(health(&view).compactions, 1);
        assert!(nudge(&view).is_none());
        view.epochs[0].before_tokens = 0;
        assert_eq!(
            health_line(&view).as_deref(),
            Some("Context health: OK · compacted 1 times")
        );
        view.epoch = 0;
        assert!(epoch_line(&view).is_none());
        assert!(health_line(&view).is_none());
    }

    #[test]
    fn full_context_nudge_uses_latest_request_and_never_advises_an_acp_agent() {
        let mut view = ModelView {
            context_window: 1_000,
            breakdown: ContextUsage {
                conversation: 950,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(
            nudge(&view)
                .unwrap()
                .starts_with("The context is nearly full")
        );
        // Prefer the latest request, including its window, over the fallback.
        view.sent = Some(SentContext {
            usage: ContextUsage {
                conversation: 400,
                ..Default::default()
            },
            max_context: 1_000,
            ..Default::default()
        });
        assert!(nudge(&view).is_none());
        view.sent.as_mut().unwrap().usage.conversation = 950;
        assert!(nudge(&view).is_some());
        view.acp = true;
        view.epoch = 2;
        view.epochs = vec![epoch(1, 0, 1_000, 950), epoch(2, 1, 1_000, 950)];
        assert!(epoch_line(&view).is_none());
        assert!(health_line(&view).is_none());
        assert!(nudge(&view).is_none());
    }

    #[test]
    fn model_view_replies_cannot_cross_a_reopen_or_a_selection_generation() {
        let mut request = Request::default();
        let mut state = crate::state::WorkspaceState::default();
        state.select(Some("project".into()), Some("A".into()));
        let selected = state.selection();
        request.invalidate();
        let old = request.ticket();
        assert!(request.accepts(old, state.current(&selected), true));
        assert!(!request.accepts(old, true, false));
        state.select(Some("project".into()), Some("B".into()));
        state.select(Some("project".into()), Some("A".into()));
        assert!(!request.accepts(old, state.current(&selected), true));
        request.invalidate();
        assert!(!request.accepts(old, true, true));
        assert!(request.accepts(request.ticket(), true, true));
    }

    #[test]
    fn only_the_current_compaction_without_new_turns_can_be_undone() {
        let mut view = ModelView::default();
        assert!(!can_undo(&view));
        view.compacted = true;
        assert!(!can_undo(&view));
        view.epoch = 2;
        assert!(!can_undo(&view));
        view.epochs = vec![epoch(2, 1, 1_000, 800)];
        assert!(can_undo(&view));
        view.compacted = false;
        view.epochs[0].kind = "prune_only".into();
        assert!(can_undo(&view));
        view.epochs[0].has_new_turns = true;
        assert!(!can_undo(&view));
        view.epochs[0].has_new_turns = false;
        view.epochs[0].strategy = wisp_dto::NEW_DISCUSSION_STRATEGY.into();
        assert!(!can_undo(&view));
        view.epochs[0].strategy = "recovery".into();
        assert!(!can_undo(&view));
        view.epochs[0].strategy = "manual".into();
        view.acp = true;
        assert!(!can_undo(&view));
    }

    fn row(kind: ModelRowKind, text: &str, chars: usize) -> ModelViewRow {
        ModelViewRow {
            kind,
            tool: None,
            calls: vec![],
            text: text.into(),
            chars,
        }
    }

    #[test]
    fn the_summary_says_how_much_is_sent_and_whether_it_is_everything() {
        let mut view = ModelView::default();
        assert_eq!(
            summary(&view),
            "Nothing has been sent in this conversation yet."
        );
        view.rows = vec![
            row(ModelRowKind::System, "You are Wisp.", 8_000),
            row(ModelRowKind::User, "hello", 5),
        ];
        view.chars = 8_005;
        assert_eq!(
            summary(&view),
            "2 messages, about 2.0k tokens by length. Everything in the transcript is still sent."
        );
        view.compacted = true;
        assert!(summary(&view).contains("replaced by a summary"));
    }

    #[test]
    fn the_working_set_is_listed_by_kind_with_shares() {
        let view = ModelView {
            rows: vec![],
            chars: 0,
            compacted: false,
            breakdown: wisp_server::desktop::ContextUsage {
                system_prompt: 300,
                skills: 100,
                conversation: 600,
                ..Default::default()
            },
            epoch: 0,
            sent: None,
            ..Default::default()
        };
        assert_eq!(
            by_kind(&view),
            [
                ("System prompt", 300, 30),
                ("Skills", 100, 10),
                ("Conversation", 600, 60)
            ]
        );
        let empty = ModelView {
            breakdown: Default::default(),
            ..view
        };
        assert!(by_kind(&empty).is_empty());
    }

    fn tool(name: &str, description: &str) -> ContextToolDetail {
        ContextToolDetail {
            name: name.into(),
            description: description.into(),
        }
    }

    fn sent() -> SentContext {
        SentContext {
            usage: ContextUsage {
                system_prompt: 2_000,
                tool_definitions: 6_000,
                mcp_dynamic_tools: 1_000,
                conversation: 11_000,
                ..Default::default()
            },
            details: wisp_server::desktop::ContextUsageDetails {
                system_prompt: "You are Wisp.".into(),
                tool_definitions: vec![
                    tool("read", "\n  Read a file.\nMore about reading."),
                    tool("shell", "Run a command."),
                ],
                mcp_dynamic_tools: vec![tool("pubmed_search", "Search PubMed.")],
                ..Default::default()
            },
            max_context: 200_000,
            restored: false,
        }
    }

    #[test]
    fn the_latest_request_is_every_kind_with_its_share_of_the_window() {
        let sent = sent();
        let kinds = sent_kinds(&sent);
        assert_eq!(
            kinds.iter().map(|(kind, ..)| *kind).collect::<Vec<_>>(),
            Sent::ALL
        );
        assert_eq!(kinds[0], (Sent::SystemPrompt, 2_000, 1));
        assert_eq!(kinds[1], (Sent::ToolDefinitions, 6_000, 3));
        // A kind that holds nothing is still listed, as the WebView lists it.
        assert_eq!(kinds[2], (Sent::Rules, 0, 0));
        assert_eq!(kinds[6], (Sent::Conversation, 11_000, 6));
        assert_eq!(
            sent_line(&sent),
            "The latest request to the model: about 20.0k of 200.0k tokens, 10% of its context."
        );
        // A window that is not known: the request is the whole.
        let unknown = SentContext {
            max_context: 0,
            ..sent.clone()
        };
        assert_eq!(sent_kinds(&unknown)[6], (Sent::Conversation, 11_000, 55));
        assert_eq!(
            sent_line(&unknown),
            "The latest request to the model: about 20.0k tokens."
        );
    }

    #[test]
    fn restored_counts_keep_percentages_without_offering_missing_details() {
        let original = sent();
        let restored = SentContext {
            details: Default::default(),
            restored: true,
            ..original.clone()
        };
        assert_eq!(sent_kinds(&restored), sent_kinds(&original));
        assert_eq!(sent_line(&restored), sent_line(&original));
        assert!(
            Sent::ALL
                .into_iter()
                .all(|kind| !sent_opens(&restored, kind))
        );
        let large = SentContext {
            usage: ContextUsage {
                conversation: usize::MAX,
                ..Default::default()
            },
            max_context: usize::MAX,
            ..restored
        };
        assert_eq!(sent_kinds(&large)[6].2, 100);
    }

    #[test]
    fn each_kind_opens_to_its_tools_or_its_text() {
        let sent = sent();
        let Holds::Tools(built_in) = holds(&sent, Sent::ToolDefinitions) else {
            panic!("tools");
        };
        assert_eq!(
            built_in
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["read", "shell"]
        );
        assert_eq!(tool_line(&built_in[0]), "Read a file.");
        assert_eq!(
            holds(&sent, Sent::DynamicTools),
            Holds::Tools(&sent.details.mcp_dynamic_tools)
        );
        assert_eq!(
            holds(&sent, Sent::SystemPrompt),
            Holds::Text("You are Wisp.")
        );
        assert_eq!(holds(&sent, Sent::Conversation), Holds::Nothing);
        assert!(sent_opens(&sent, Sent::ToolDefinitions));
        assert!(sent_opens(&sent, Sent::SystemPrompt));
        // Nothing to read in it, or the rows below are what it holds.
        assert!(!sent_opens(&sent, Sent::Rules));
        assert!(!sent_opens(&sent, Sent::SubagentDefinitions));
        assert!(!sent_opens(&sent, Sent::Conversation));
        assert_eq!(tool_line(&tool("x", "")), "");
        // A long text opens cut, saying how much is left out.
        assert_eq!(opened_text("rules\n"), "rules");
        let long = "é".repeat(OPENED_LIMIT + 3);
        let opened = opened_text(&long);
        assert!(opened.ends_with("\n[… 3 more characters]"), "{opened}");
        assert_eq!(
            opened.chars().count(),
            OPENED_LIMIT + "\n[… 3 more characters]".chars().count()
        );
    }

    #[test]
    fn a_row_is_labelled_summarised_and_weighed() {
        let mut tool = row(ModelRowKind::Tool, "\n  400 reads.fq\nmore", 3_000);
        tool.tool = Some("shell".into());
        assert_eq!(label(&tool), "shell");
        assert_eq!(line(&tool), "400 reads.fq");
        assert!(opens(&tool));
        let view = ModelView {
            rows: vec![],
            chars: 12_000,
            compacted: false,
            breakdown: Default::default(),
            epoch: 0,
            sent: None,
            ..Default::default()
        };
        assert_eq!(share(&tool, &view), "≈750 · 25%");

        let hello = row(ModelRowKind::User, "hello", 5);
        assert_eq!(label(&hello), "You");
        // Too small to be a share of anything, but never nothing.
        assert_eq!(share(&hello, &view), "≈2");
        assert!(!opens(&hello));
        // One line too long for a row is opened to be read.
        assert!(opens(&row(ModelRowKind::User, &"long ".repeat(40), 200)));

        let mut asking = row(ModelRowKind::Assistant, "", 40);
        asking.calls = vec!["shell".into(), "read".into()];
        assert_eq!(label(&asking), "Wisp");
        assert_eq!(line(&asking), "Asks for shell, read");
        // Nothing was said: there is nothing more to open.
        assert!(!opens(&asking));
        asking.text = "Counting.".into();
        assert_eq!(line(&asking), "Counting. → shell, read");

        assert_eq!(label(&row(ModelRowKind::System, "x", 1)), "Instructions");
        assert_eq!(label(&row(ModelRowKind::Summary, "x", 1)), "Summary");
        assert_eq!(label(&row(ModelRowKind::Tool, "x", 1)), "Tool");
        // An empty view has no shares to work out.
        assert_eq!(share(&hello, &ModelView::default()), "≈2");
    }
}
