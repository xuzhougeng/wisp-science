//! Reusing a range of a conversation's turns, as the WebView's Quote /
//! reuse does: the turns are rendered as a quote the user puts in front of
//! a message in another conversation, or the conversation's model distills
//! them into an experience draft the user reads, changes and may keep as a
//! memory. The source conversation is only read. Preparing a destination may
//! create an empty conversation; the quote itself stays in the client's draft.
//!
//! The excerpt is `wisp_core::ContextManager::render_excerpt`, and the
//! experience prompt and evidence are `wisp_core::session_experience`,
//! both shared with the WebView's commands.
use std::time::Duration;

use anyhow::{bail, ensure, Result};
use wisp_dto::{
    native_conversations::{ReuseDestination, ReuseDestinations},
    SessionExcerpt, SessionExperience,
};
use wisp_llm::{Message, Role};

use crate::{desktop::TurnRef, Server};

/// As long as the WebView waits for the experience draft.
const WAIT: Duration = Duration::from_secs(180);

/// The longest experience draft asked of the model, in tokens, as the
/// WebView caps it.
const EXPERIENCE_TOKENS: u64 = 4096;

/// The chosen turns: the 0-based numbers of the first and the last among
/// the conversation's user messages, and every saved message from the
/// first one up to the user message after the last.
struct Range {
    first: usize,
    last: usize,
    messages: Vec<Message>,
}

impl Server {
    /// Independently page writable destinations, including conversations that
    /// the sidebar has not loaded. Filter titles and writability before counting
    /// the page, so frozen branches cannot hide an older usable destination.
    pub async fn reuse_destinations(
        &self,
        project: &str,
        source: &str,
        query: &str,
        pages: usize,
    ) -> Result<ReuseDestinations> {
        self.own_conversation(project, source).await?;
        let wanted = pages
            .max(1)
            .saturating_mul(crate::desktop::CONVERSATION_PAGE);
        let query = query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut cursor: Option<(i64, String)> = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            let batch = self
                .0
                .store
                .list_sessions_page(
                    project,
                    cursor.as_ref().map(|(ts, id)| (*ts, id.as_str())),
                    crate::desktop::CONVERSATION_PAGE,
                )
                .await?;
            let full = batch.len() == crate::desktop::CONVERSATION_PAGE;
            cursor = batch.last().map(|(id, _, ts, ..)| (*ts, id.clone()));
            for (id, title, ..) in batch {
                if id == source
                    || !seen.insert(id.clone())
                    || !title.to_lowercase().contains(&query)
                    || !self.reuse_destination_writable(project, &id).await?
                {
                    continue;
                }
                if rows.len() == wanted {
                    return Ok(ReuseDestinations { rows, more: true });
                }
                rows.push(ReuseDestination { id, title });
            }
            if !full {
                return Ok(ReuseDestinations { rows, more: false });
            }
        }
    }

    async fn reuse_destination_writable(&self, project: &str, target: &str) -> Result<bool> {
        let store = &self.0.store;
        Ok(store.frame_state_scope(target).await?
            == Some(wisp_store::StateScope::mainline(project))
            && !store.session_is_shelved(target).await?
            && store.session_dispatched_from(target).await?.is_none()
            && !store.session_branch_frozen(target).await?
            && !self.archived(target).await?)
    }

    /// Recheck immediately before the client modifies a draft. A destination
    /// may have been frozen, archived, moved or deleted since the list arrived.
    /// With no destination, create the ordinary empty conversation. No model is
    /// called and no quoted text is sent or saved by this operation.
    pub async fn prepare_reuse_destination(
        &self,
        project: &str,
        source: &str,
        target: Option<&str>,
    ) -> Result<String> {
        self.own_conversation(project, source).await?;
        match target {
            Some(target) => {
                self.own_conversation(project, target).await?;
                ensure!(
                    target != source,
                    "Choose another conversation for the quote."
                );
                ensure!(self.reuse_destination_writable(project, target).await?,
                    "This conversation can no longer receive the quote. Choose another destination.");
                Ok(target.to_owned())
            }
            None => self.create_conversation(project).await,
        }
    }

    /// Renders the turns from `first` to `last` (in either order) of
    /// `session` as a quote for another conversation. Refused for a
    /// conversation an ACP agent runs, for a turn that is still running and
    /// for a turn the saved conversation does not have.
    pub async fn render_session_excerpt(
        &self,
        project: &str,
        session: &str,
        first: &TurnRef,
        last: &TurnRef,
    ) -> Result<SessionExcerpt> {
        let range = self.reused_range(project, session, first, last).await?;
        let excerpt = wisp_core::ContextManager::render_excerpt(
            &range.messages,
            wisp_core::context::EXCERPT_MAX_BYTES,
        )
        .map_err(anyhow::Error::msg)?;
        let title = self
            .0
            .store
            .session_title(session)
            .await?
            .unwrap_or_default();
        Ok(SessionExcerpt {
            session_id: session.to_owned(),
            title,
            start_user_index: range.first,
            end_user_index: range.last,
            text: excerpt.text,
            truncated: excerpt.truncated,
        })
    }

    /// Has the conversation's model distill the turns from `first` to
    /// `last` into an editable experience draft, steered by the user's
    /// optional `focus`. Nothing is saved: the draft is the user's to
    /// change, quote or keep as a memory.
    pub async fn draft_session_experience(
        &self,
        project: &str,
        session: &str,
        first: &TurnRef,
        last: &TurnRef,
        focus: Option<&str>,
    ) -> Result<SessionExperience> {
        let range = self.reused_range(project, session, first, last).await?;
        let (evidence, truncated) =
            wisp_core::session_experience::evidence(&range.messages).map_err(anyhow::Error::msg)?;
        let prompt = wisp_core::session_experience::request(
            focus,
            range.first + 1,
            range.last + 1,
            &evidence,
            truncated,
        )
        .map_err(anyhow::Error::msg)?;
        // The conversation's own model, as the WebView asks it, kept short.
        let store = &self.0.store;
        let options = self.stored_options(session).await?;
        let mut model = self.0.model.read().unwrap().pick(&options.model)?.provider;
        let routes = crate::network::load(store).await;
        crate::network::route_model(&mut model.proxy, &routes);
        model.max_tokens = match model.max_tokens {
            0 => EXPERIENCE_TOKENS,
            cap => cap.min(EXPERIENCE_TOKENS),
        };
        let provider = (self.0.models)(model);
        let messages = [
            Message::system(wisp_core::session_experience::SYSTEM_PROMPT),
            Message::user(prompt),
        ];
        let reply = match tokio::time::timeout(WAIT, provider.complete(&messages, &[])).await {
            Err(_) => bail!("Experience generation timed out. Please try again."),
            Ok(Err(error)) => bail!(
                "{}",
                crate::network::explain(store, &format!("Experience generation failed: {error}"))
                    .await
            ),
            Ok(Ok(reply)) => reply,
        };
        let content = reply.content.trim();
        ensure!(
            !content.is_empty(),
            "The model returned an empty experience draft."
        );
        Ok(SessionExperience {
            content: content.to_owned(),
            truncated,
        })
    }

    /// Finds the turns from `first` to `last` the way the transcript names
    /// them, refusing what the WebView refuses.
    async fn reused_range(
        &self,
        project: &str,
        session: &str,
        first: &TurnRef,
        last: &TurnRef,
    ) -> Result<Range> {
        let session = session.trim();
        ensure!(!session.is_empty(), "No session to quote from.");
        self.own_conversation(project, session).await?;
        ensure!(
            crate::acp_turn::agent_of(&self.0.store, session)
                .await?
                .is_none(),
            "ACP conversations cannot be used as a quote source."
        );
        // The earlier turn has more user messages after it.
        let (first, last) = if first.from_end >= last.from_end {
            (first, last)
        } else {
            (last, first)
        };
        // Only finished turns are quoted: the running one is the latest.
        ensure!(
            !(last.from_end == 0 && self.session(session).live.lock().unwrap().running),
            "Wait for the selected turns to finish."
        );
        let (start, _) = self.locate_turn(session, first).await?;
        let (end, next) = self.locate_turn(session, last).await?;
        let transcript = self.numbered_transcript(session).await?;
        let users_before = |seq: i64| {
            transcript
                .iter()
                .filter(|(at, message)| *at < seq && message.role == Role::User)
                .count()
        };
        let messages: Vec<Message> = transcript
            .iter()
            .filter(|(seq, _)| *seq >= start && next.is_none_or(|next| *seq < next))
            .map(|(_, message)| message.clone())
            .collect();
        ensure!(
            !messages.is_empty(),
            "The selected turns are not available."
        );
        Ok(Range {
            first: users_before(start),
            last: users_before(end),
            messages,
        })
    }
}
