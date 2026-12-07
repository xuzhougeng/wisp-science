use super::*;

/// Drop suggested follow-ups for `frame_id`. A late `FollowUps` event for a
/// session that is running again is ignored where it is received.
pub(crate) fn dismiss_follow_up_questions(
    questions: RwSignal<HashMap<String, Vec<String>>>,
    frame_id: &str,
) {
    questions.update(|all| {
        all.remove(frame_id);
    });
}

pub(crate) fn begin_pending_turn(
    pending: RwSignal<HashMap<String, usize>>,
    running: RwSignal<HashSet<String>>,
    id: &str,
) {
    pending.update(|m| {
        *m.entry(id.to_string()).or_insert(0) += 1;
    });
    running.update(|r| {
        r.insert(id.to_string());
    });
}

pub(crate) fn finish_pending_turn(
    pending: RwSignal<HashMap<String, usize>>,
    running: RwSignal<HashSet<String>>,
    id: &str,
) {
    let remaining = pending.with(|m| m.get(id).copied().unwrap_or(0));
    if remaining > 1 {
        pending.update(|m| {
            if let Some(n) = m.get_mut(id) {
                *n -= 1;
            }
        });
        return;
    }
    pending.update(|m| {
        m.remove(id);
    });
    running.update(|r| {
        r.remove(id);
    });
}

pub(crate) fn clear_running_if_idle(
    pending: RwSignal<HashMap<String, usize>>,
    running: RwSignal<HashSet<String>>,
    id: &str,
) {
    if pending.with(|m| m.get(id).copied().unwrap_or(0)) == 0 {
        running.update(|r| {
            r.remove(id);
        });
    }
}

pub(crate) fn strip_approval_pending(items: &mut Vec<ChatItem>) {
    items.retain(|i| {
        !matches!(
            i,
            ChatItem::ApprovalPending { .. } | ChatItem::AcpPermission { .. }
        )
    });
}

/// Land a live plan update: it replaces only the card this turn is still
/// writing, so plans from earlier turns stay as the plan's history. Shared by
/// the ACP plan update and the built-in `propose_plan` result.
pub(crate) fn upsert_plan_card(items: &mut Vec<ChatItem>, card: PlanCard) {
    if let Some(index) = items
        .iter()
        .rposition(|row| matches!(row, ChatItem::Plan(plan) if plan.state == PlanState::Streaming))
    {
        items[index] = ChatItem::Plan(card);
    } else {
        let index = process_item_insert_index(items);
        items.insert(index, ChatItem::Plan(card));
    }
}

/// Turn end freezes the plan the turn produced. `Streaming` also marks which
/// card live updates may replace, so settling it keeps the next turn's plan a
/// separate card instead of overwriting this one.
pub(crate) fn settle_plan_cards(items: &mut [ChatItem]) {
    for item in items {
        if let ChatItem::Plan(plan) = item {
            plan.state = PlanState::Ready;
        }
    }
}

pub(crate) fn upsert_review(items: &mut Vec<ChatItem>, report: ReviewReport) {
    if let Some(existing) = items
        .iter_mut()
        .find(|item| matches!(item, ChatItem::Review(current) if current.id == report.id))
    {
        *existing = ChatItem::Review(report);
    } else {
        let index = trailing_queue_start(items);
        items.insert(index, ChatItem::Review(report));
    }
}

pub(crate) fn is_error_assistant(item: &ChatItem) -> bool {
    matches!(item, ChatItem::Assistant { text, .. } if text.starts_with("Error: "))
}

pub(crate) fn strip_error_at(items: &mut Vec<ChatItem>, idx: usize) {
    if idx < items.len() && is_error_assistant(&items[idx]) {
        items.remove(idx);
    }
}

pub(crate) fn ensure_streaming_assistant(items: &mut Vec<ChatItem>, model: Option<String>) {
    let queue_start = trailing_queue_start(items);
    let has_blank = items[..queue_start]
        .iter()
        .rev()
        .any(|i| matches!(i, ChatItem::Assistant { text, .. } if text.trim().is_empty()));
    if !has_blank {
        items.insert(
            queue_start,
            ChatItem::Assistant {
                text: String::new(),
                model,
                resources: Vec::new(),
            },
        );
    }
}

/// Re-stamp the current turn's reply with the label the backend reports on
/// its usage events — the model that actually served the round. The label
/// guessed when the turn started can be stale (a Magpie connection, a model
/// rebound at the turn boundary). Rows after a review transition keep their
/// own label.
pub(crate) fn stamp_turn_reply_model(items: &mut [ChatItem], model: &str) {
    let model = model.trim();
    if model.is_empty() {
        return;
    }
    let turn_start = items
        .iter()
        .rposition(|item| matches!(item, ChatItem::User(_)))
        .map_or(0, |index| index + 1);
    for item in items[turn_start..].iter_mut() {
        match item {
            ChatItem::ReviewTransition { .. } => break,
            ChatItem::Assistant { model: slot, .. } if slot.as_deref() != Some(model) => {
                *slot = Some(model.to_string());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod stamp_turn_reply_model_tests {
    use super::stamp_turn_reply_model;
    use crate::dto::{ChatItem, ReviewTransitionPhase};

    fn reply(text: &str, model: Option<&str>) -> ChatItem {
        ChatItem::Assistant {
            text: text.into(),
            model: model.map(Into::into),
            resources: Vec::new(),
        }
    }

    fn model_of(item: &ChatItem) -> Option<&str> {
        match item {
            ChatItem::Assistant { model, .. } => model.as_deref(),
            _ => None,
        }
    }

    #[test]
    fn restamps_only_the_current_turn_before_any_review() {
        let mut items = vec![
            ChatItem::User("earlier".into()),
            reply("old", Some("Default")),
            ChatItem::User("now".into()),
            reply("preamble", Some("Default")),
            ChatItem::Reasoning("why".into()),
            reply("answer", None),
            ChatItem::ReviewTransition {
                phase: ReviewTransitionPhase::Correcting,
                model: Some("Reviewer".into()),
            },
            reply("correction", Some("Reviewer")),
        ];
        stamp_turn_reply_model(&mut items, "Magpie · deepseek/deepseek-flash");
        assert_eq!(model_of(&items[1]), Some("Default"));
        assert_eq!(
            model_of(&items[3]),
            Some("Magpie · deepseek/deepseek-flash")
        );
        assert_eq!(
            model_of(&items[5]),
            Some("Magpie · deepseek/deepseek-flash")
        );
        assert_eq!(model_of(&items[7]), Some("Reviewer"));
    }

    #[test]
    fn an_empty_label_leaves_the_reply_alone() {
        let mut items = vec![ChatItem::User("q".into()), reply("a", Some("Default"))];
        stamp_turn_reply_model(&mut items, "  ");
        assert_eq!(model_of(&items[1]), Some("Default"));
    }
}

pub(crate) fn last_tool_input(items: &[ChatItem], tool: &str) -> String {
    items
        .iter()
        .rev()
        .find_map(|i| match i {
            ChatItem::Tool {
                name,
                input,
                ok: None,
                ..
            } if name == tool => Some(input.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Live notice for a model request being recovered inside the running turn
/// (#1641). One per session; cleared by the next model output or the turn end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StreamRecoveryNotice {
    pub phase: String,
    pub cause: String,
    pub attempt: u64,
    pub max_attempts: u64,
    pub retry_in_ms: u64,
    pub error: String,
}

/// Drop a failed stream attempt's draft (#1641): trim exactly the bytes the
/// cut stream had forwarded from the trailing assistant / reasoning rows ahead
/// of the queued-user tail, removing rows that become empty. Stops at the
/// first other row, so tool results and completed messages stay.
pub(crate) fn discard_stream_draft(
    items: &mut Vec<ChatItem>,
    mut text_bytes: usize,
    mut reasoning_bytes: usize,
) {
    let mut index = process_item_insert_index(items);
    while index > 0 && (text_bytes > 0 || reasoning_bytes > 0) {
        index -= 1;
        let (text, budget) = match &mut items[index] {
            ChatItem::Assistant { text, .. } if !text.starts_with("Error: ") => {
                (text, &mut text_bytes)
            }
            ChatItem::Reasoning(text) => (text, &mut reasoning_bytes),
            _ => break,
        };
        // Deltas were appended whole, so the boundary is exact; snapping only
        // guards `truncate` if the counts ever drift.
        let mut keep = text.len().saturating_sub(*budget);
        while keep > 0 && !text.is_char_boundary(keep) {
            keep -= 1;
        }
        *budget -= text.len() - keep;
        text.truncate(keep);
        let empty = text.is_empty();
        if empty {
            items.remove(index);
        }
    }
}

pub(crate) fn trailing_queue_start(items: &[ChatItem]) -> usize {
    items
        .iter()
        .rposition(|item| !matches!(item, ChatItem::QueuedUser { .. }))
        .map(|i| i + 1)
        .unwrap_or(0)
}

pub(crate) fn start_user_turn(
    items: &mut Vec<ChatItem>,
    text: String,
    model: Option<String>,
    queue_id: Option<u64>,
) {
    let incoming_body = composer_text_from_user_message(&text);
    // Queue turns carry their backend id, so remove exactly that optimistic
    // row. Equal message bodies are allowed to have different attachments.
    if let Some(queue_id) = queue_id {
        if let Some(idx) = items
            .iter()
            .position(|item| matches!(item, ChatItem::QueuedUser { id, .. } if *id == queue_id))
        {
            let display = match &items[idx] {
                ChatItem::QueuedUser { text: queued, .. } if queued.len() > text.len() => {
                    queued.clone()
                }
                _ => text,
            };
            items.splice(
                idx..=idx,
                [
                    ChatItem::User(display),
                    ChatItem::Assistant {
                        text: String::new(),
                        model,
                        resources: Vec::new(),
                    },
                ],
            );
        } else {
            let index = trailing_queue_start(items);
            items.splice(
                index..index,
                [
                    ChatItem::User(text),
                    ChatItem::Assistant {
                        text: String::new(),
                        model,
                        resources: Vec::new(),
                    },
                ],
            );
        }
        return;
    }
    // Mid-turn cut-ins predate the queue id propagation and remain transient
    // rows (id == 0). Only those rows may use text matching as a fallback.
    if let Some((idx, queued)) = items.iter().enumerate().find_map(|(i, item)| match item {
        ChatItem::QueuedUser {
            id: 0,
            text: queued,
        } if queued == &text || composer_text_from_user_message(queued) == incoming_body => {
            Some((i, queued.clone()))
        }
        _ => None,
    }) {
        // Prefer the longer display form, mirroring the ack path below.
        let display = if queued.len() > text.len() {
            queued
        } else {
            text
        };
        items.splice(
            idx..=idx,
            [
                ChatItem::User(display),
                ChatItem::Assistant {
                    text: String::new(),
                    model,
                    resources: Vec::new(),
                },
            ],
        );
    } else if let Some(idx) = items.windows(2).position(|pair| {
        matches!(
            &pair[0],
            ChatItem::User(s)
                if s == &text || composer_text_from_user_message(s) == incoming_body
        ) && matches!(&pair[1], ChatItem::Assistant { text: assistant, .. } if assistant.is_empty())
    }) {
        // Normal sends are rendered optimistically. The backend User event is
        // only an acknowledgement in that case, so do not append a duplicate.
        // Prefer the longer display form when one side still lacks the
        // "Uploaded files:" (or reference) suffix.
        if let ChatItem::User(existing) = &mut items[idx] {
            if text.len() > existing.len() {
                *existing = text;
            }
        }
    } else {
        items.push(ChatItem::User(text));
        items.push(ChatItem::Assistant {
            text: String::new(),
            model,
            resources: Vec::new(),
        });
    }
}

#[cfg(test)]
mod start_user_turn_tests {
    use super::super::{
        excerpt_quote, experience_quote, quote_source_label, EXCERPT_SOURCE_PREFIX,
    };
    use super::{
        append_assistant_delta, append_reasoning_delta, completed_activity_end,
        completed_activity_groups, composer_text_from_user_message, dismiss_follow_up_questions,
        is_commentary_at, is_image_generation_tool, is_tool_activity, is_video_generation_tool,
        message_with_attachments, message_with_composer_context, message_with_quotes,
        message_with_read_only_quotes, process_item_insert_index, runtime_object_quote,
        selection_targets_center_file, start_user_turn, trailing_queue_start, ComposerQuote,
        ComposerReferenceChip,
    };
    use crate::dto::{
        AppContextNotice, ChatItem, ContextUsage, PlanCard, ReviewTransitionPhase, SessionExcerpt,
    };
    use crate::i18n::Locale;
    use leptos::*;
    use std::collections::HashMap;

    #[test]
    fn short_turn_projection_preserves_existing_activity_boundaries() {
        // Include metadata, action boundaries, final answers and queued turns.
        let variants = [
            ChatItem::Reasoning("why".into()),
            ChatItem::Assistant {
                text: "answer".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::System("metadata".into()),
            ChatItem::ApprovalPending {
                tool: "shell".into(),
                preview: "cmd".into(),
                message: "Allow?".into(),
            },
        ];
        for a in &variants {
            for b in &variants {
                for busy in [false, true] {
                    let items = vec![
                        ChatItem::User("first".into()),
                        a.clone(),
                        b.clone(),
                        ChatItem::User("second".into()),
                        a.clone(),
                        b.clone(),
                        ChatItem::QueuedUser {
                            id: 1,
                            text: "queued".into(),
                        },
                    ];
                    let runs = HashMap::new();
                    let projection = super::activity_projection(&items, busy, &runs);
                    let mut index = 0;
                    while index < items.len() {
                        let expected = completed_activity_end(&items, index, busy, &runs);
                        assert_eq!(projection.ends[index], expected, "row {index}, busy {busy}");
                        assert_eq!(
                            projection.commentary[index],
                            is_commentary_at(&items, index)
                        );
                        index = expected.unwrap_or(index + 1);
                    }
                }
            }
        }
        assert_eq!(
            super::activity_projection(
                &[ChatItem::Reasoning("live".into())],
                true,
                &HashMap::new()
            )
            .ends,
            [None]
        );
    }

    #[test]
    fn live_activity_is_bounded_and_does_not_hide_action_cards() {
        let mut items = vec![ChatItem::User("Analyze".into())];
        items.extend((0..3700).map(|i| ChatItem::Reasoning(format!("step {i}"))));
        items.insert(
            100,
            ChatItem::ApprovalPending {
                tool: "shell".into(),
                preview: "command".into(),
                message: "Allow?".into(),
            },
        );
        let projection = super::activity_projection(&items, true, &HashMap::new());
        assert_eq!(projection.ends[1], Some(100));
        assert_eq!(projection.ends[100], None);
        assert_eq!(
            projection.ends[101],
            Some(items.len() - super::LIVE_ACTIVITY_TAIL)
        );
        assert!(projection.ends[items.len() - super::LIVE_ACTIVITY_TAIL..]
            .iter()
            .all(Option::is_none));
        items.push(ChatItem::QueuedUser {
            id: 1,
            text: "Next".into(),
        });
        let queued = super::activity_projection(&items, true, &HashMap::new());
        assert_eq!(queued.ends[101], projection.ends[101]);
    }

    #[test]
    fn excerpt_quotes_name_the_conversation_and_stay_out_of_the_edit_path() {
        let excerpt = SessionExcerpt {
            session_id: "s-1".into(),
            title: "  counts.csv  ".into(),
            start_user_index: 2,
            end_user_index: 4,
            text: "User:\nq\n\nAssistant:\na\n".into(),
            truncated: false,
        };
        let quote = excerpt_quote(&excerpt, Locale::En);
        assert_eq!(
            quote.source.as_deref(),
            Some("conversation:counts.csv · turns 3–5")
        );
        // A file-like title must not turn the quote into an editable file.
        assert_eq!(quote.workspace_source(), None);
        assert_eq!(
            quote_source_label(quote.source.as_deref().unwrap()),
            "counts.csv · turns 3–5"
        );
        assert_eq!(quote_source_label("notes.md"), "notes.md");
        let message = message_with_quotes("continue from here", &[quote]);
        assert_eq!(
            message,
            "Quoted turns from an earlier conversation `counts.csv · turns 3–5`:\n\
             > User:\n> q\n> \n> Assistant:\n> a\n\ncontinue from here"
        );
        assert!(!message.contains("AI source-edit instruction"));

        let single = excerpt_quote(
            &SessionExcerpt {
                title: String::new(),
                start_user_index: 0,
                end_user_index: 0,
                ..excerpt
            },
            Locale::Zh,
        );
        assert_eq!(
            single.source.as_deref(),
            Some(&*format!("{EXCERPT_SOURCE_PREFIX}未命名会话 · 第 1 轮"))
        );
    }

    #[test]
    fn experience_quotes_keep_edited_procedure_and_source_without_requesting_a_file_edit() {
        let excerpt = SessionExcerpt {
            title: "analysis.py".into(),
            start_user_index: 3,
            end_user_index: 6,
            text: "original transcript".into(),
            ..SessionExcerpt::default()
        };
        let quote = experience_quote(
            &excerpt,
            "  Validate counts before normalization.  ",
            Locale::En,
        );
        assert_eq!(quote.workspace_source(), None);
        assert_eq!(
            quote_source_label(quote.source.as_deref().unwrap()),
            "analysis.py · turns 4–7"
        );
        let message = message_with_quotes("Apply this to the new dataset", &[quote]);
        assert!(message
            .contains("Reusable experience distilled from conversation `analysis.py · turns 4–7`"));
        assert!(message.contains("> Validate counts before normalization."));
        assert!(message.contains("Apply this to the new dataset"));
        assert!(!message.contains("original transcript"));
        assert!(!message.contains("AI source-edit instruction"));
    }

    #[test]
    fn dismiss_follow_up_questions_removes_only_that_session() {
        let runtime = create_runtime();
        let questions = create_rw_signal(HashMap::from([
            ("s1".to_string(), vec!["one?".into()]),
            ("s2".to_string(), vec!["two?".into()]),
        ]));
        dismiss_follow_up_questions(questions, "s1");
        assert_eq!(
            questions.get_untracked().keys().collect::<Vec<_>>(),
            vec!["s2"]
        );
        runtime.dispose();
    }

    #[test]
    fn message_with_attachments_appends_suffix() {
        assert_eq!(
            message_with_attachments("描述下图片", &["uploads/a.png".into()]),
            "描述下图片\n\nUploaded files: uploads/a.png"
        );
        assert_eq!(
            message_with_attachments("  ", &["uploads/a.png".into()]),
            "Uploaded files: uploads/a.png"
        );
    }

    #[test]
    fn message_with_attachments_removes_leaked_arrow_controls() {
        let body = "\u{1c}  描述\u{1d}图片\u{1e}\t细节\u{1f} \n";
        assert_eq!(message_with_attachments(body, &[]), "描述图片\t细节");
        assert_eq!(
            message_with_attachments(body, &["uploads/a.png".into()]),
            "描述图片\t细节\n\nUploaded files: uploads/a.png"
        );
        assert_eq!(message_with_attachments("\u{1c}\u{1d}", &[]), "");
        assert_eq!(
            message_with_attachments("\u{1c}\u{1d}", &["uploads/a.png".into()]),
            "Uploaded files: uploads/a.png"
        );
    }

    #[test]
    fn message_with_context_keeps_reference_labels_for_transcript_ui() {
        let refs = vec![
            ComposerReferenceChip::Artifact {
                id: "a1".into(),
                name: "counts.csv".into(),
            },
            ComposerReferenceChip::Session {
                id: "s1".into(),
                title: "QC review".into(),
                project_name: "Atlas".into(),
            },
            ComposerReferenceChip::Project {
                id: "p1".into(),
                name: "Atlas".into(),
            },
            ComposerReferenceChip::Skill {
                name: "bear-review".into(),
            },
            ComposerReferenceChip::Workflow {
                id: "roundtable".into(),
                name: "Roundtable".into(),
            },
            ComposerReferenceChip::Context {
                id: "ssh:cpu1".into(),
                label: "CPU1".into(),
            },
            ComposerReferenceChip::Runtime {
                context_id: "local".into(),
                context_label: "Local".into(),
                language: "r".into(),
            },
        ];
        assert_eq!(
            message_with_composer_context(
                "Compare these",
                &["uploads/plot.png".into()],
                &refs,
                &[]
            ),
            "Compare these\n\nUploaded files: uploads/plot.png\n\nAttached artifacts: counts.csv\n\nAttached sessions: Atlas / QC review\n\nProject context: Atlas\n\nSelected skills: bear-review\n\nSelected workflows: Roundtable\n\nTarget environments: CPU1\n\nTarget runtimes: R · Local"
        );
    }

    #[test]
    fn runtime_object_quote_skips_placeholder_fields() {
        assert_eq!(
            runtime_object_quote("Python", "df", "DataFrame", "(100, 3)", "2.3 MB"),
            "[Python runtime] df: DataFrame = (100, 3) (2.3 MB)"
        );
        assert_eq!(
            runtime_object_quote("R", "fit", "lm", "—", "—"),
            "[R runtime] fit: lm"
        );
    }

    #[test]
    fn message_with_quotes_prefixes_blockquotes() {
        assert_eq!(
            message_with_quotes(
                "这是什么意思?",
                &[ComposerQuote::plain("line one\nline two")]
            ),
            "> line one\n> line two\n\n这是什么意思?"
        );
        assert_eq!(message_with_quotes("plain", &[]), "plain");
        assert_eq!(
            message_with_quotes("", &[ComposerQuote::plain("ctx")]),
            "> ctx"
        );
    }

    #[test]
    fn center_selection_match_requires_two_real_paths() {
        assert!(selection_targets_center_file(
            Some("analysis.R"),
            Some("analysis.R")
        ));
        assert!(!selection_targets_center_file(None, None));
        assert!(!selection_targets_center_file(Some("analysis.R"), None));
        assert!(!selection_targets_center_file(None, Some("analysis.R")));
    }

    #[test]
    fn read_only_quotes_keep_source_without_edit_instruction() {
        let message = message_with_read_only_quotes(
            "这是什么意思?",
            &[ComposerQuote::from_selection(
                "plot(1:3)",
                Some("analysis.R".into()),
            )],
        );
        assert!(message.starts_with(
            "Selected excerpt from workspace file `analysis.R`:\n> plot(1:3)\n\n这是什么意思?"
        ));
        assert!(!message.contains("AI source-edit instruction"));
    }

    #[test]
    fn workspace_quote_carries_an_actionable_edit_target() {
        let message = message_with_quotes(
            "改成散点图",
            &[ComposerQuote::from_selection(
                "plot(1:3)",
                Some("analysis.R".into()),
            )],
        );
        assert!(message.starts_with(
            "Selected excerpt from workspace file `analysis.R`:\n> plot(1:3)\n\n改成散点图"
        ));
        assert!(message.contains("read the selected workspace file first"));
        assert!(message.contains("edit tool"));
        assert!(message.ends_with("Target file: `analysis.R`"));
    }

    #[test]
    fn immutable_reference_quote_does_not_request_a_file_edit() {
        let message = message_with_quotes(
            "解释一下",
            &[ComposerQuote::from_selection(
                "result",
                Some("artifact:report".into()),
            )],
        );
        assert!(message.starts_with("Selected excerpt from reference `artifact:report`:"));
        assert!(!message.contains("AI source-edit instruction"));

        let binary = message_with_quotes(
            "改一下",
            &[ComposerQuote::from_selection(
                "rendered text",
                Some("manuscript.docx".into()),
            )],
        );
        assert!(binary.starts_with("Selected excerpt from reference `manuscript.docx`:"));
        assert!(!binary.contains("AI source-edit instruction"));
    }

    #[test]
    fn does_not_duplicate_when_backend_acks_bare_body() {
        let display = message_with_attachments("图片里有啥文字?", &["uploads/img.png".into()]);
        let mut items = vec![
            ChatItem::User(display.clone()),
            ChatItem::Assistant {
                text: String::new(),
                model: Some("gpt".into()),
                resources: Vec::new(),
            },
        ];
        start_user_turn(
            &mut items,
            "图片里有啥文字?".into(),
            Some("gpt".into()),
            None,
        );
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0], ChatItem::User(s) if s == &display));
    }

    #[test]
    fn upgrades_optimistic_row_when_ack_has_suffix() {
        let display = message_with_attachments("描述下图片", &["uploads/img.png".into()]);
        let mut items = vec![
            ChatItem::User("描述下图片".into()),
            ChatItem::Assistant {
                text: String::new(),
                model: None,
                resources: Vec::new(),
            },
        ];
        start_user_turn(&mut items, display.clone(), None, None);
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0], ChatItem::User(s) if s == &display));
        assert_eq!(composer_text_from_user_message(&display), "描述下图片");
    }

    #[test]
    fn acp_activity_preserves_stream_order_after_a_started_reply() {
        let mut items = vec![
            ChatItem::User("查下文献".into()),
            ChatItem::Assistant {
                text: "我先查近年文献".into(),
                model: Some("Codex".into()),
                resources: Vec::new(),
            },
        ];

        append_reasoning_delta(&mut items, "Searching for literature.".into());
        let idx = process_item_insert_index(&items);
        items.insert(
            idx,
            ChatItem::AcpTool {
                call_id: "1".into(),
                title: "web_search".into(),
                kind: "search".into(),
                status: "in_progress".into(),
                content: String::new(),
                locations: String::new(),
            },
        );

        assert!(matches!(&items[0], ChatItem::User(_)));
        assert!(matches!(&items[1], ChatItem::Assistant { text, .. } if text == "我先查近年文献"));
        assert!(matches!(&items[2], ChatItem::Reasoning(t) if t == "Searching for literature."));
        assert!(matches!(&items[3], ChatItem::AcpTool { .. }));
        assert!(is_commentary_at(&items, 1));
    }

    #[test]
    fn native_thinking_precedes_reply_and_stays_at_the_tail() {
        // Native reasoning models can emit thinking before any visible reply;
        // keep it after the streaming placeholder in arrival order.
        let mut items = vec![
            ChatItem::User("hi".into()),
            ChatItem::Assistant {
                text: String::new(),
                model: None,
                resources: Vec::new(),
            },
        ];

        append_reasoning_delta(&mut items, "Let me think.".into());

        assert!(matches!(&items[1], ChatItem::Assistant { text, .. } if text.is_empty()));
        assert!(matches!(&items[2], ChatItem::Reasoning(t) if t == "Let me think."));
    }

    #[test]
    fn active_deltas_stay_before_queued_turns() {
        let mut items = vec![
            ChatItem::User("alpha".into()),
            ChatItem::Assistant {
                text: "echo:alpha".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::QueuedUser {
                id: 1,
                text: "queued".into(),
            },
        ];

        assert_eq!(trailing_queue_start(&items), 2);
        append_assistant_delta(
            &mut items,
            ":tail".into(),
            None,
            crate::dto::TextContinuation::Append,
        );

        assert!(matches!(
            &items[1],
            ChatItem::Assistant { text, .. } if text == "echo:alpha:tail"
        ));
        assert!(matches!(&items[2], ChatItem::QueuedUser { text, .. } if text == "queued"));
    }

    #[test]
    fn assistant_deltas_do_not_cross_tool_rows() {
        let mut items = vec![
            ChatItem::User("question".into()),
            ChatItem::Assistant {
                text: "first status".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::Tool {
                name: "python".into(),
                ok: Some(true),
                input: "print(1)".into(),
                output: "1".into(),
                started_at_ms: None,
                duration_ms: Some(1),
            },
        ];

        append_assistant_delta(
            &mut items,
            "final answer".into(),
            None,
            crate::dto::TextContinuation::First,
        );

        assert!(matches!(&items[1], ChatItem::Assistant { text, .. } if text == "first status"));
        assert!(matches!(&items[3], ChatItem::Assistant { text, .. } if text == "final answer"));
    }

    #[test]
    fn intermediate_assistant_rows_are_commentary_not_final_answers() {
        let assistant = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let tool = |name: &str| ChatItem::Tool {
            name: name.into(),
            ok: Some(true),
            input: String::new(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: None,
        };
        let items = vec![
            ChatItem::User("question".into()),
            assistant("first status"),
            tool("python"),
            assistant("second status"),
            ChatItem::Reasoning("checking".into()),
            tool("read_file"),
            assistant("final answer"),
        ];

        assert!(is_commentary_at(&items, 1));
        assert!(is_commentary_at(&items, 3));
        assert!(!is_commentary_at(&items, 6));
    }

    #[test]
    fn commentary_skips_empty_placeholders() {
        let assistant = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let items = vec![
            ChatItem::User("question".into()),
            assistant("checking"),
            assistant(""),
            ChatItem::Tool {
                name: "python".into(),
                ok: Some(true),
                input: String::new(),
                output: String::new(),
                started_at_ms: None,
                duration_ms: Some(1),
            },
            assistant("final answer"),
        ];
        assert!(is_commentary_at(&items, 1));
        assert!(!is_commentary_at(&items, 4));
    }

    #[test]
    fn image_generation_is_not_folded_into_tool_activity() {
        let image = ChatItem::Tool {
            name: "generate_image".into(),
            ok: None,
            input: "figures/pathway.png".into(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: None,
        };

        assert!(is_image_generation_tool("generate_image"));
        assert!(!is_tool_activity(&image));
    }

    #[test]
    fn video_generation_is_not_folded_into_tool_activity() {
        let video = ChatItem::Tool {
            name: "generate_video".into(),
            ok: None,
            input: "media/clip.mp4".into(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: None,
        };

        assert!(is_video_generation_tool("generate_video"));
        assert!(!is_video_generation_tool("generate_image"));
        assert!(!is_tool_activity(&video));
    }

    #[test]
    fn context_tombstones_are_not_folded_into_tool_activity() {
        let tombstone = ChatItem::Tool {
            name: "read".into(),
            ok: Some(true),
            input: String::new(),
            output: "[compacted; full content archived at wisp-history:abc — retrieve only narrow ranges with read/grep; do not load the whole archive back into context]".into(),
            started_at_ms: None,
            duration_ms: None,
        };
        assert!(tombstone.is_context_tombstone());
        assert!(!is_tool_activity(&tombstone));
    }

    #[test]
    fn completed_activity_folds_until_the_final_answer() {
        let assistant = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let items = vec![
            ChatItem::User("question".into()),
            assistant("checking"),
            ChatItem::Reasoning("thinking".into()),
            ChatItem::Tool {
                name: "read".into(),
                ok: Some(true),
                input: String::new(),
                output: String::new(),
                started_at_ms: None,
                duration_ms: Some(4),
            },
            ChatItem::FileChanged("results/new.csv".into()),
            ChatItem::Tool {
                name: "write".into(),
                ok: Some(true),
                input: String::new(),
                output: String::new(),
                started_at_ms: None,
                duration_ms: Some(2),
            },
            assistant("final answer"),
        ];

        let completed_runs = HashMap::new();
        assert_eq!(
            completed_activity_end(&items, 1, false, &completed_runs),
            Some(6)
        );
        assert_eq!(
            completed_activity_end(&items, 1, true, &completed_runs),
            None
        );

        // Persisted transcripts contain per-round usage between tool phases.
        let mut recorded = items.clone();
        recorded.insert(
            4,
            ChatItem::Usage {
                input: 100,
                output: 10,
                reasoning: 0,
                cached: 0,
                ctx_tokens: 0,
                max_context: 0,
                context_usage: ContextUsage::default(),
            },
        );
        recorded.insert(5, ChatItem::compaction(100, 50, "auto", Some(1)));
        assert_eq!(
            completed_activity_end(&recorded, 1, false, &completed_runs),
            Some(8)
        );
        assert_eq!(
            completed_activity_end(&recorded, 1, true, &completed_runs),
            None
        );
        // Final report and trailing metadata stay outside the disclosure.
        recorded.push(recorded[4].clone());
        assert_eq!(
            completed_activity_end(&recorded, 1, false, &completed_runs),
            Some(8)
        );
        recorded.push(ChatItem::User("next question".into()));
        assert_eq!(
            completed_activity_end(&recorded, 1, true, &completed_runs),
            Some(8)
        );
        recorded.insert(
            6,
            ChatItem::ApprovalPending {
                tool: "write".into(),
                preview: "results".into(),
                message: "Approve?".into(),
            },
        );
        assert_eq!(
            completed_activity_end(&recorded, 1, false, &completed_runs),
            Some(4)
        );
    }

    #[test]
    fn completed_activity_keeps_one_summary_across_phase_glue() {
        let assistant = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let tool = |ok: Option<bool>| ChatItem::Tool {
            name: "python".into(),
            ok,
            input: "plot()".into(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: Some(50),
        };
        let usage = ChatItem::Usage {
            input: 100,
            output: 10,
            reasoning: 0,
            cached: 0,
            ctx_tokens: 0,
            max_context: 0,
            context_usage: ContextUsage::default(),
        };
        let notice = ChatItem::AppContextNotice(AppContextNotice {
            context_id: "app".into(),
            app_name: "plot".into(),
            state: "ready".into(),
            summary: String::new(),
            structured_preview: None,
        });
        let mut items = vec![ChatItem::User("plot the heatmap".into())];
        for phase in 0..7 {
            items.push(assistant(&format!("phase {phase}")));
            items.push(ChatItem::Assistant {
                text: String::new(),
                model: None,
                resources: Vec::new(),
            });
            items.push(ChatItem::Reasoning(format!("thinking {phase}")));
            items.push(tool(Some(true)));
            items.push(ChatItem::FileChanged(format!("fig{phase}.png")));
            items.push(usage.clone());
            items.push(notice.clone());
            items.push(ChatItem::ReviewTransition {
                phase: ReviewTransitionPhase::Passed,
                model: None,
            });
            if phase == 3 {
                items.push(ChatItem::compaction(1000, 500, "auto", Some(1)));
            }
        }
        items.push(tool(None));
        items.push(assistant("The heatmap is ready."));
        items.push(usage);

        let completed_runs = HashMap::new();
        let groups = completed_activity_groups(&items, false, &completed_runs);
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0].start, 1);
        assert_eq!(
            completed_activity_end(&items, 1, false, &completed_runs),
            Some(groups[0].end)
        );
        assert!(matches!(
            items[groups[0].end],
            ChatItem::Assistant { ref text, .. } if text == "The heatmap is ready."
        ));
        assert!(is_commentary_at(&items, 1));
        assert!(!is_commentary_at(&items, groups[0].end));
    }

    #[test]
    fn propose_plan_cards_stay_outside_the_processed_summary() {
        let completed_runs = HashMap::new();
        let items = vec![
            ChatItem::User("Prepare the regression plan".into()),
            ChatItem::Plan(PlanCard::default()),
        ];
        assert!(completed_activity_groups(&items, false, &completed_runs).is_empty());
        assert_eq!(
            completed_activity_end(&items, 1, false, &completed_runs),
            None
        );

        let items = vec![
            ChatItem::User("Inspect then plan".into()),
            ChatItem::Reasoning("checking".into()),
            ChatItem::Tool {
                name: "read".into(),
                ok: Some(true),
                input: String::new(),
                output: String::new(),
                started_at_ms: None,
                duration_ms: Some(2),
            },
            ChatItem::Plan(PlanCard::default()),
        ];
        let groups = completed_activity_groups(&items, false, &completed_runs);
        assert_eq!(groups, vec![1..3]);
    }

    #[test]
    fn historical_activity_can_fold_while_the_latest_turn_is_busy() {
        let assistant = |text: &str| ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        };
        let items = vec![
            ChatItem::User("old".into()),
            ChatItem::Reasoning("old thought".into()),
            assistant("old answer"),
            ChatItem::User("current".into()),
            ChatItem::Reasoning("current thought".into()),
        ];

        let completed_runs = HashMap::new();
        assert_eq!(
            completed_activity_end(&items, 1, true, &completed_runs),
            Some(2)
        );
        assert_eq!(
            completed_activity_end(&items, 4, true, &completed_runs),
            None
        );
    }

    #[test]
    fn tool_rows_stay_before_the_usage_tail() {
        let items = vec![
            ChatItem::User("question".into()),
            ChatItem::Assistant {
                text: "status".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::Usage {
                input: 10,
                output: 2,
                reasoning: 0,
                cached: 0,
                ctx_tokens: 0,
                max_context: 0,
                context_usage: ContextUsage::default(),
            },
            ChatItem::QueuedUser {
                id: 1,
                text: "next".into(),
            },
        ];

        assert_eq!(process_item_insert_index(&items), 2);
    }

    #[test]
    fn promotes_queued_turn_when_backend_acks_bare_body() {
        let display = message_with_attachments("图片里有啥文字?", &["uploads/img.png".into()]);
        let mut items = vec![
            ChatItem::User("alpha".into()),
            ChatItem::Assistant {
                text: "done".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::QueuedUser {
                id: 1,
                text: display.clone(),
            },
        ];

        start_user_turn(&mut items, "图片里有啥文字?".into(), None, Some(1));

        assert_eq!(items.len(), 4);
        assert!(matches!(&items[2], ChatItem::User(s) if s == &display));
        assert!(matches!(
            &items[3],
            ChatItem::Assistant { text, .. } if text.is_empty()
        ));
    }

    #[test]
    fn backend_user_event_promotes_the_matching_queued_turn() {
        let mut items = vec![
            ChatItem::User("alpha".into()),
            ChatItem::Assistant {
                text: "done".into(),
                model: None,
                resources: Vec::new(),
            },
            ChatItem::QueuedUser {
                id: 1,
                text: "queued".into(),
            },
            ChatItem::QueuedUser {
                id: 2,
                text: "later".into(),
            },
        ];

        start_user_turn(&mut items, "queued".into(), Some("model".into()), Some(1));

        assert!(matches!(&items[2], ChatItem::User(text) if text == "queued"));
        assert!(matches!(
            &items[3],
            ChatItem::Assistant { text, model, .. } if text.is_empty() && model.as_deref() == Some("model")
        ));
        assert!(matches!(&items[4], ChatItem::QueuedUser { text, .. } if text == "later"));
    }

    #[test]
    fn untagged_user_event_does_not_guess_between_normal_queue_rows() {
        let mut items = vec![
            ChatItem::QueuedUser {
                id: 1,
                text: "same".into(),
            },
            ChatItem::QueuedUser {
                id: 2,
                text: "same".into(),
            },
        ];

        start_user_turn(&mut items, "same".into(), None, None);

        assert!(matches!(&items[0], ChatItem::QueuedUser { id: 1, .. }));
        assert!(matches!(&items[1], ChatItem::QueuedUser { id: 2, .. }));
        assert!(matches!(&items[2], ChatItem::User(text) if text == "same"));
    }
}

pub(crate) fn append_assistant_delta(
    items: &mut Vec<ChatItem>,
    delta: String,
    model: Option<String>,
    continuation: TextContinuation,
) {
    let end = process_item_insert_index(items);
    let insert_at = continuation.rejoin(
        items,
        end,
        |row| matches!(row, ChatItem::Assistant { text, .. } if !text.is_empty()),
        |row| match row {
            ChatItem::Reasoning(text) => Some(text),
            _ => None,
        },
    );
    if let Some(ChatItem::Assistant { text, .. }) =
        insert_at.checked_sub(1).and_then(|idx| items.get_mut(idx))
    {
        if continuation != TextContinuation::First || text.is_empty() {
            text.push_str(&delta);
            return;
        }
    }
    items.insert(
        insert_at,
        ChatItem::Assistant {
            text: delta,
            model,
            resources: Vec::new(),
        },
    );
}

/// A replayed page can already have a usage footer while the turn is still
/// streaming. Insert reply fragments and process rows before that footer.
pub(crate) fn process_item_insert_index(items: &[ChatItem]) -> usize {
    let queue_start = trailing_queue_start(items);
    if queue_start > 0 && matches!(items[queue_start - 1], ChatItem::Usage { .. }) {
        queue_start - 1
    } else {
        queue_start
    }
}

pub(crate) fn is_run_monitor_tool(name: &str) -> bool {
    matches!(name, "monitor_run" | "wisp_monitor_run")
}

pub(crate) fn is_image_generation_tool(name: &str) -> bool {
    name == "generate_image"
}

pub(crate) fn is_video_generation_tool(name: &str) -> bool {
    name == "generate_video"
}

pub(crate) fn is_tool_activity(item: &ChatItem) -> bool {
    if item.is_context_tombstone() {
        return false;
    }
    match item {
        ChatItem::Tool { name, .. } => {
            name != "attempt_completion"
                && !is_run_monitor_tool(name)
                && !is_image_generation_tool(name)
                && !is_video_generation_tool(name)
        }
        ChatItem::AcpTool { .. } => true,
        _ => false,
    }
}

/// Rows that can sit between tool phases without ending the process. Trailing
/// copies stay outside the disclosure so the final report is not wrapped.
pub(crate) fn is_activity_glue(item: &ChatItem) -> bool {
    match item {
        ChatItem::Usage { .. }
        | ChatItem::Compaction { .. }
        | ChatItem::FileChanged(_)
        | ChatItem::AppContextNotice(_)
        | ChatItem::System(_)
        | ChatItem::Checkpoint(_)
        | ChatItem::ReviewTransition { .. } => true,
        ChatItem::Assistant { text, .. } if text.trim().is_empty() => true,
        ChatItem::Tool { name, .. } if name == "attempt_completion" => true,
        _ => false,
    }
}

/// Assistant text that introduces a tool is visible commentary, while the last
/// assistant row in a turn keeps the full answer treatment.
pub(crate) fn is_commentary_at(items: &[ChatItem], index: usize) -> bool {
    is_commentary_before(items, index, is_tool_activity)
}

fn is_commentary_before(
    items: &[ChatItem],
    index: usize,
    is_activity: impl Fn(&ChatItem) -> bool,
) -> bool {
    match items.get(index) {
        Some(ChatItem::Assistant { text, .. })
            if !text.trim().is_empty() && !text.starts_with("Error: ") => {}
        _ => return false,
    }
    items[index + 1..]
        .iter()
        .find(|item| !is_activity_glue(item) && !matches!(item, ChatItem::Reasoning(_)))
        .is_some_and(is_activity)
}

pub(crate) fn is_turn_activity_at(
    items: &[ChatItem],
    index: usize,
    completed_runs: &HashMap<String, usize>,
) -> bool {
    // A completed monitor whose card lives inside its exact submission is
    // process activity too. Standalone/active Run cards remain boundaries.
    let is_activity = |item: &ChatItem| {
        is_tool_activity(item)
            || (!item.is_context_tombstone()
                && matches!(item, ChatItem::Tool { name, input, .. }
                    if is_run_monitor_tool(name) && completed_runs.contains_key(input.trim())))
    };
    matches!(items.get(index), Some(ChatItem::Reasoning(_)))
        || items.get(index).is_some_and(is_activity)
        || is_commentary_before(items, index, is_activity)
}

/// Keep a bounded live tail even when one autonomous turn lasts for hours.
/// Action cards and final answers are boundaries and are never hidden here.
pub(crate) const LIVE_ACTIVITY_TAIL: usize = 48;

pub(crate) struct ActivityProjection {
    pub activity: Vec<bool>,
    pub commentary: Vec<bool>,
    pub ends: Vec<Option<usize>>,
}

/// Linear projection: do not search for the next User from every row.
pub(crate) fn activity_projection(
    items: &[ChatItem],
    busy: bool,
    completed_runs: &HashMap<String, usize>,
) -> ActivityProjection {
    let mut activity = vec![false; items.len()];
    let mut commentary = vec![false; items.len()];
    let mut next_step = false;
    let mut next_activity = false;
    for (index, item) in items.iter().enumerate().rev() {
        let step = is_tool_activity(item);
        let process = step
            || (!item.is_context_tombstone()
                && matches!(item, ChatItem::Tool { name, input, .. }
                if is_run_monitor_tool(name) && completed_runs.contains_key(input.trim())));
        let assistant = matches!(item, ChatItem::Assistant { text, .. }
            if !text.trim().is_empty() && !text.starts_with("Error: "));
        commentary[index] = assistant && next_step;
        activity[index] =
            process || matches!(item, ChatItem::Reasoning(_)) || (assistant && next_activity);
        if !is_activity_glue(item) && !matches!(item, ChatItem::Reasoning(_)) {
            next_step = step;
            next_activity = process;
        }
    }
    let queue_start = trailing_queue_start(items);
    let live_start = items[..queue_start]
        .iter()
        .rposition(|item| matches!(item, ChatItem::User(_)))
        .map_or(0, |index| index + 1);
    let fold_before = queue_start
        .saturating_sub(LIVE_ACTIVITY_TAIL)
        .max(live_start);
    let mut ends = vec![None; items.len()];
    let mut index = 0;
    while index < items.len() {
        let allowed = !busy || index < live_start || index < fold_before;
        if !allowed || !activity[index] {
            index += 1;
            continue;
        }
        let start = index;
        let limit = if busy && index >= live_start {
            fold_before
        } else {
            items.len()
        };
        let mut end = index + 1;
        index += 1;
        while index < limit && (activity[index] || is_activity_glue(&items[index])) {
            if activity[index] {
                end = index + 1;
            }
            index += 1;
        }
        ends[start] = Some(end);
    }
    ActivityProjection {
        activity,
        commentary,
        ends,
    }
}

/// End (exclusive) of the contiguous process activity that can collapse once
/// its turn is complete. The active tail stays expanded while `busy` is true;
/// turns followed by another user message are historical and may still fold.
pub(crate) fn completed_activity_end(
    items: &[ChatItem],
    start: usize,
    busy: bool,
    completed_runs: &HashMap<String, usize>,
) -> Option<usize> {
    if !is_turn_activity_at(items, start, completed_runs) {
        return None;
    }

    let boundary = items[start + 1..]
        .iter()
        .position(|item| matches!(item, ChatItem::User(_) | ChatItem::QueuedUser { .. }))
        .map(|offset| start + 1 + offset);
    let historical = boundary.is_some_and(|index| matches!(items[index], ChatItem::User(_)));
    if busy && !historical {
        return None;
    }

    let turn_end = boundary.unwrap_or(items.len());
    let mut end = start;
    for index in start..turn_end {
        if is_turn_activity_at(items, index, completed_runs) {
            end = index + 1;
        } else if is_activity_glue(&items[index]) {
            continue;
        } else {
            break;
        }
    }
    // Metadata between phases belongs inside the disclosure. Leave trailing
    // usage/compaction outside, and never cross a final answer or action card.
    Some(end)
}

/// Completed process groups in walk order. Used by tests to assert a finished
/// turn collapses to one Processed summary instead of repeating the turn clock.
#[cfg(test)]
pub(crate) fn completed_activity_groups(
    items: &[ChatItem],
    busy: bool,
    completed_runs: &HashMap<String, usize>,
) -> Vec<std::ops::Range<usize>> {
    let projection = activity_projection(items, busy, completed_runs);
    let mut groups = Vec::new();
    let mut index = 0;
    while index < items.len() {
        if let Some(end) = projection.ends[index] {
            groups.push(index..end);
            index = end;
        } else {
            index += 1;
        }
    }
    groups
}

pub(crate) fn append_reasoning_delta(items: &mut Vec<ChatItem>, delta: String) {
    let insert_at = process_item_insert_index(items);
    if let Some(ChatItem::Reasoning(text)) =
        insert_at.checked_sub(1).and_then(|idx| items.get_mut(idx))
    {
        text.push_str(&delta);
        return;
    }
    items.insert(insert_at, ChatItem::Reasoning(delta));
}

/// Cap on streamed tool output kept in the transcript. Long tasks (package
/// installs, training loops) can otherwise grow one string without bound and
/// every re-render lays out megabytes of DOM.
pub(crate) const MAX_STREAM_OUTPUT_BYTES: usize = 64 * 1024;

/// Terminal-style append: `\r` rewinds to the start of the current line so
/// progress bars (`====>`, tqdm, curl) overwrite in place instead of piling
/// up thousands of stale frames, `\r\n` stays a plain newline, and the stored
/// text is trimmed to a bounded tail. A chunk ending in a bare `\r` keeps it
/// so the next chunk can distinguish CRLF from a rewind.
pub(crate) fn push_terminal_chunk(output: &mut String, chunk: &str) {
    let mut rest = chunk;
    if output.ends_with('\r') && !rest.is_empty() {
        output.pop();
        if let Some(stripped) = rest.strip_prefix('\n') {
            output.push('\n');
            rest = stripped;
        } else {
            truncate_last_line(output);
        }
    }
    while let Some(pos) = rest.find('\r') {
        output.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if after.is_empty() {
            output.push('\r');
            rest = after;
            break;
        }
        if let Some(stripped) = after.strip_prefix('\n') {
            output.push('\n');
            rest = stripped;
        } else {
            truncate_last_line(output);
            rest = after;
        }
    }
    output.push_str(rest);
    if output.len() > MAX_STREAM_OUTPUT_BYTES {
        let mut cut = output.len() - MAX_STREAM_OUTPUT_BYTES;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        output.drain(..cut);
    }
}

fn truncate_last_line(output: &mut String) {
    let line_start = output.rfind('\n').map_or(0, |index| index + 1);
    output.truncate(line_start);
}

/// Render-time variant for text persisted with raw `\r` (run stdout tails).
pub(crate) fn fold_carriage_returns(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let mut folded = String::with_capacity(text.len());
    push_terminal_chunk(&mut folded, text);
    if folded.ends_with('\r') {
        folded.pop();
    }
    folded
}

pub(crate) fn append_stdout_chunk(items: &mut Vec<ChatItem>, chunk: String) {
    let queue_start = trailing_queue_start(items);
    if let Some(idx) = items[..queue_start]
        .iter()
        .rposition(|item| matches!(item, ChatItem::Tool { .. }))
    {
        if let ChatItem::Tool { output, .. } = &mut items[idx] {
            push_terminal_chunk(output, &chunk);
            return;
        }
    }
    let mut output = String::new();
    push_terminal_chunk(&mut output, &chunk);
    items.insert(
        queue_start,
        ChatItem::Tool {
            name: "stdout".into(),
            ok: None,
            input: String::new(),
            output,
            started_at_ms: None,
            duration_ms: None,
        },
    );
}

// --- Streaming delta batching (#65) ------------------------------------------
//
// The backend emits one `agent` event per LLM/stdout chunk. Applying each one
// writes the `items` signal, and every write re-runs the thread view and the
// artifact scan — O(conversation length) work per token, which freezes long
// conversations. Buffer the append-only deltas and flush them on a short timer
// so the signal is written at most ~20×/s regardless of token rate.

pub(crate) enum PendingDelta {
    Text(String, TextContinuation),
    Reasoning(String),
    Stdout(String),
}

pub(crate) type DeltaBuf = Rc<RefCell<HashMap<String, Vec<PendingDelta>>>>;

/// Append a delta to a session's queue, coalescing consecutive same-kind chunks.
pub(crate) fn queue_delta(buf: &DeltaBuf, fid: String, d: PendingDelta) {
    let mut map = buf.borrow_mut();
    let q = map.entry(fid).or_default();
    match (q.last_mut(), d) {
        (Some(PendingDelta::Text(s, _)), PendingDelta::Text(n, TextContinuation::Append)) => {
            s.push_str(&n)
        }
        (Some(PendingDelta::Reasoning(s)), PendingDelta::Reasoning(n)) => s.push_str(&n),
        (Some(PendingDelta::Stdout(s)), PendingDelta::Stdout(n)) => s.push_str(&n),
        (_, d) => q.push(d),
    }
}

/// Apply all buffered deltas to their sessions in arrival order.
pub(crate) fn flush_delta_buf(
    buf: &DeltaBuf,
    active: RwSignal<Option<String>>,
    items: RwSignal<Vec<ChatItem>>,
    transcripts: RwSignal<HashMap<String, Vec<ChatItem>>>,
    models: RwSignal<Vec<ModelProfile>>,
    session_models: RwSignal<HashMap<String, String>>,
    magpie: RwSignal<Option<MagpieModelDto>>,
) {
    let drained: Vec<_> = buf.borrow_mut().drain().collect();
    if drained.is_empty() {
        return;
    }
    let _perf = crate::bindings::perf_scope("stream.flush_deltas");
    let profiles = models.get_untracked();
    let bindings = session_models.get_untracked();
    let magpie = magpie.get_untracked();
    for (fid, deltas) in drained {
        let model = session_reply_label(&profiles, &bindings, Some(&fid), magpie.as_ref());
        route_items(active, items, transcripts, &fid, move |v| {
            for d in deltas {
                match d {
                    PendingDelta::Text(s, continuation) => {
                        append_assistant_delta(v, s, model.clone(), continuation)
                    }
                    PendingDelta::Reasoning(s) => append_reasoning_delta(v, s),
                    PendingDelta::Stdout(s) => append_stdout_chunk(v, s),
                }
            }
        });
    }
}

pub(crate) fn schedule_delta_flush(
    buf: &DeltaBuf,
    scheduled: &Rc<Cell<bool>>,
    active: RwSignal<Option<String>>,
    items: RwSignal<Vec<ChatItem>>,
    transcripts: RwSignal<HashMap<String, Vec<ChatItem>>>,
    models: RwSignal<Vec<ModelProfile>>,
    session_models: RwSignal<HashMap<String, String>>,
    magpie: RwSignal<Option<MagpieModelDto>>,
) {
    if scheduled.get() {
        return;
    }
    scheduled.set(true);
    let buf = buf.clone();
    let scheduled = scheduled.clone();
    set_timeout(
        move || {
            scheduled.set(false);
            flush_delta_buf(
                &buf,
                active,
                items,
                transcripts,
                models,
                session_models,
                magpie,
            );
        },
        std::time::Duration::from_millis(50),
    );
}

/// How old a timestamp is, in the unit a compact label should use. Beyond
/// `RELATIVE_TIME_MAX_DAYS` a day count stops being readable ("412d"), so the
/// caller shows a calendar date instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelativeAge {
    JustNow,
    Minutes(i64),
    Hours(i64),
    Days(i64),
    Older,
}

pub(crate) const RELATIVE_TIME_MAX_DAYS: i64 = 30;

pub(crate) fn relative_age(secs: i64) -> RelativeAge {
    let secs = secs.max(0);
    if secs < 45 {
        RelativeAge::JustNow
    } else if secs < 3600 {
        RelativeAge::Minutes((secs / 60).max(1))
    } else if secs < 86_400 {
        RelativeAge::Hours(secs / 3600)
    } else if secs / 86_400 <= RELATIVE_TIME_MAX_DAYS {
        RelativeAge::Days(secs / 86_400)
    } else {
        RelativeAge::Older
    }
}

pub(crate) fn format_relative_time(ts: i64, locale: Locale) -> String {
    if ts <= 0 {
        return String::new();
    }
    let now_ms = js_sys::Date::now();
    let ts_ms = if ts > 1_000_000_000_000 {
        ts as f64
    } else {
        ts as f64 * 1000.0
    };
    match relative_age(((now_ms - ts_ms) / 1000.0) as i64) {
        RelativeAge::JustNow => t(locale, "time.just_now").into(),
        RelativeAge::Minutes(n) => tf(locale, "time.minutes", &[("n", &n.to_string())]),
        RelativeAge::Hours(n) => tf(locale, "time.hours", &[("n", &n.to_string())]),
        RelativeAge::Days(n) => tf(locale, "time.days", &[("n", &n.to_string())]),
        RelativeAge::Older => {
            let date = js_sys::Date::new(&JsValue::from_f64(ts_ms));
            let now = js_sys::Date::new(&JsValue::from_f64(now_ms));
            if date.get_full_year() == now.get_full_year() {
                format!("{:02}-{:02}", date.get_month() + 1, date.get_date())
            } else {
                format!(
                    "{:04}-{:02}-{:02}",
                    date.get_full_year(),
                    date.get_month() + 1,
                    date.get_date()
                )
            }
        }
    }
}

#[cfg(test)]
mod relative_age_tests {
    use super::{relative_age, RelativeAge, RELATIVE_TIME_MAX_DAYS};

    #[test]
    fn recent_ages_keep_their_compact_units() {
        assert_eq!(relative_age(-5), RelativeAge::JustNow);
        assert_eq!(relative_age(44), RelativeAge::JustNow);
        assert_eq!(relative_age(45), RelativeAge::Minutes(1));
        assert_eq!(relative_age(3599), RelativeAge::Minutes(59));
        assert_eq!(relative_age(3600), RelativeAge::Hours(1));
        assert_eq!(relative_age(86_399), RelativeAge::Hours(23));
        assert_eq!(relative_age(86_400), RelativeAge::Days(1));
    }

    #[test]
    fn old_timestamps_switch_to_a_date_instead_of_a_day_count() {
        let day = 86_400;
        assert_eq!(
            relative_age(RELATIVE_TIME_MAX_DAYS * day),
            RelativeAge::Days(RELATIVE_TIME_MAX_DAYS)
        );
        assert_eq!(
            relative_age((RELATIVE_TIME_MAX_DAYS + 1) * day),
            RelativeAge::Older
        );
        assert_eq!(relative_age(400 * day), RelativeAge::Older);
    }
}

/// Compact local clock for transcript metadata. Today's messages use `HH:mm`;
/// older messages add the date so revisiting long-running sessions is unambiguous.
pub(crate) fn format_message_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let ts_ms = if ts > 1_000_000_000_000 {
        ts as f64
    } else {
        ts as f64 * 1000.0
    };
    let date = js_sys::Date::new(&JsValue::from_f64(ts_ms));
    let now = js_sys::Date::new(&JsValue::from_f64(js_sys::Date::now()));
    let clock = format!("{:02}:{:02}", date.get_hours(), date.get_minutes());
    if date.get_full_year() == now.get_full_year()
        && date.get_month() == now.get_month()
        && date.get_date() == now.get_date()
    {
        clock
    } else if date.get_full_year() == now.get_full_year() {
        format!("{:02}-{:02} {clock}", date.get_month() + 1, date.get_date())
    } else {
        format!(
            "{:04}-{:02}-{:02} {clock}",
            date.get_full_year(),
            date.get_month() + 1,
            date.get_date()
        )
    }
}

pub(crate) fn format_message_datetime(ts: i64, locale: Locale) -> String {
    if ts <= 0 {
        return String::new();
    }
    let ts_ms = if ts > 1_000_000_000_000 {
        ts as f64
    } else {
        ts as f64 * 1000.0
    };
    js_sys::Date::new(&JsValue::from_f64(ts_ms))
        .to_locale_string(
            if locale == Locale::Zh {
                "zh-CN"
            } else {
                "en-US"
            },
            &JsValue::UNDEFINED,
        )
        .as_string()
        .unwrap_or_default()
}

#[cfg(test)]
mod terminal_chunk_tests {
    use super::*;

    #[test]
    fn carriage_return_overwrites_the_current_line() {
        let mut output = String::new();
        push_terminal_chunk(&mut output, "step 1\n10%\r20%\r100%");
        assert_eq!(output, "step 1\n100%");
    }

    #[test]
    fn crlf_stays_a_plain_newline() {
        let mut output = String::new();
        push_terminal_chunk(&mut output, "line1\r\nline2");
        assert_eq!(output, "line1\nline2");
    }

    #[test]
    fn carriage_return_split_across_chunks_is_deferred() {
        let mut output = String::new();
        push_terminal_chunk(&mut output, "done\r");
        push_terminal_chunk(&mut output, "\nnext");
        assert_eq!(output, "done\nnext");

        let mut output = String::new();
        push_terminal_chunk(&mut output, "50%\r");
        push_terminal_chunk(&mut output, "60%");
        assert_eq!(output, "60%");
    }

    #[test]
    fn output_is_capped_to_a_tail() {
        let mut output = String::new();
        for _ in 0..3 {
            push_terminal_chunk(&mut output, &"x".repeat(MAX_STREAM_OUTPUT_BYTES / 2));
        }
        push_terminal_chunk(&mut output, "tail");
        assert!(output.len() <= MAX_STREAM_OUTPUT_BYTES);
        assert!(output.ends_with("tail"));
    }

    #[test]
    fn fold_carriage_returns_keeps_only_final_progress_frames() {
        let folded = fold_carriage_returns("fetch\n|== |\r|====|\r|=====| done\nok");
        assert_eq!(folded, "fetch\n|=====| done\nok");
        assert_eq!(fold_carriage_returns("no progress"), "no progress");
    }

    #[test]
    fn stdout_chunks_fold_into_the_last_tool_output() {
        let mut items = vec![ChatItem::Tool {
            name: "shell".into(),
            ok: None,
            input: "make".into(),
            output: String::new(),
            started_at_ms: None,
            duration_ms: None,
        }];
        append_stdout_chunk(&mut items, "building\n10%\r".into());
        append_stdout_chunk(&mut items, "90%\r100%\n".into());
        match &items[0] {
            ChatItem::Tool { output, .. } => assert_eq!(output, "building\n100%\n"),
            _ => panic!("expected tool item"),
        }
    }
}

#[cfg(test)]
mod stream_recovery_tests {
    use super::*;

    fn assistant(text: &str) -> ChatItem {
        ChatItem::Assistant {
            text: text.into(),
            model: None,
            resources: Vec::new(),
        }
    }

    fn tool() -> ChatItem {
        ChatItem::Tool {
            name: "shell".into(),
            ok: Some(true),
            input: "pwd".into(),
            output: "/tmp".into(),
            started_at_ms: None,
            duration_ms: Some(1),
        }
    }

    #[test]
    fn drops_the_failed_attempts_reasoning_and_text_but_keeps_the_tool_row() {
        let mut items = vec![
            ChatItem::User("go".into()),
            tool(),
            ChatItem::Reasoning("deciding".into()),
            assistant("The partial ans"),
        ];
        discard_stream_draft(&mut items, "The partial ans".len(), "deciding".len());
        assert!(
            matches!(items.as_slice(), [ChatItem::User(text), ChatItem::Tool {
            name, ok: Some(true), input, output, started_at_ms: None, duration_ms: Some(1),
        }] if text == "go" && name == "shell" && input == "pwd" && output == "/tmp")
        );
    }

    #[test]
    fn resumes_a_rehydrated_stream_before_usage_and_queued_rows() {
        let mut items = vec![
            tool(),
            assistant("**基"),
            ChatItem::Usage {
                input: 1,
                output: 1,
                reasoning: 0,
                cached: 0,
                ctx_tokens: 1,
                max_context: 10,
                context_usage: ContextUsage::default(),
            },
            ChatItem::QueuedUser {
                id: 7,
                text: "next".into(),
            },
        ];
        append_reasoning_delta(&mut items, "核对".into());
        append_assistant_delta(
            &mut items,
            "本**".into(),
            None,
            TextContinuation::AfterReasoning {
                has_leading_reasoning: false,
            },
        );
        assert!(
            matches!(items.as_slice(), [ChatItem::Tool { .. }, ChatItem::Reasoning(r),
            ChatItem::Assistant { text, .. }, ChatItem::Usage { .. }, ChatItem::QueuedUser { .. }]
            if r == "核对" && text == "**基本**")
        );

        discard_stream_draft(&mut items, "**基本**".len(), "核对".len());
        assert!(matches!(
            items.as_slice(),
            [
                ChatItem::Tool { .. },
                ChatItem::Usage { .. },
                ChatItem::QueuedUser { .. }
            ]
        ));
    }

    #[test]
    fn trims_only_the_tail_of_a_bubble_that_already_held_a_completed_text() {
        let mut items = vec![assistant("Done part. half")];
        discard_stream_draft(&mut items, "half".len(), 0);
        assert!(
            matches!(items.as_slice(), [ChatItem::Assistant { text, model: None, resources }]
            if text == "Done part. " && resources.is_empty())
        );
    }

    #[test]
    fn skips_the_queued_user_tail_and_stops_at_non_stream_rows() {
        let mut items = vec![
            tool(),
            assistant("abc"),
            ChatItem::QueuedUser {
                id: 7,
                text: "next".into(),
            },
        ];
        discard_stream_draft(&mut items, 99, 99);
        assert!(matches!(items.as_slice(), [ChatItem::Tool {
            name, ok: Some(true), input, output, started_at_ms: None, duration_ms: Some(1),
        }, ChatItem::QueuedUser { id: 7, text }]
            if name == "shell" && input == "pwd" && output == "/tmp" && text == "next"));
    }

    #[test]
    fn leaves_an_error_card_alone() {
        let mut items = vec![assistant("Error: api: 401 invalid key")];
        discard_stream_draft(&mut items, 5, 0);
        assert!(
            matches!(items.as_slice(), [ChatItem::Assistant { text, model: None, resources }]
            if text == "Error: api: 401 invalid key" && resources.is_empty())
        );
    }
}
