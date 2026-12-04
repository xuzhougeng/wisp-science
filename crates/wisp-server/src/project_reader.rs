//! Resolve references at admission; read on the running turn so Stop can cancel it.
use crate::{config::ModelConfig, desktop::ConversationOptions, Server};
use anyhow::{ensure, Context, Result};
use std::sync::{atomic::Ordering, Arc};
use wisp_app::project_reader::{
    plan_retry, read_sessions, resolve_reference_sessions, retry_with_setup, ReaderSetup,
    READER_OUTPUT_TOKENS,
};
use wisp_dto::{native_conversations::SendRequest, ComposerReferenceArg};
use wisp_store::{SessionSearchResult, Store};

pub(super) struct ReaderJob {
    sessions: Vec<SessionSearchResult>,
    setup: Option<ReaderSetup>,
}

impl ReaderJob {
    pub(super) async fn read(
        self,
        store: &Store,
        session: &crate::output::Session,
        request: &SendRequest,
    ) -> Result<Option<String>> {
        let cancel = &session.cancel;
        let progress =
            wisp_core::swarm::SwarmReporter::new("reader", &request.message, "", |update| {
                session.update_swarm(update)
            });
        persist_progress(store, &request.session_id, &progress.snapshot(), None).await?;
        let setup = async {
            self.setup
                .ok_or_else(|| "Reader model is unavailable".to_owned())
        };
        let result = read_sessions(store, self.sessions, setup, cancel, Some(&progress)).await;
        if let Err(error) = &result {
            let phase = if cancel.load(Ordering::SeqCst) {
                wisp_dto::SwarmPhase::Cancelled
            } else {
                wisp_dto::SwarmPhase::Failed
            };
            progress.phase(phase, error);
        }
        persist_progress(store, &request.session_id, &progress.snapshot(), None).await?;
        result.map_err(anyhow::Error::msg)
    }
}

async fn persist_progress(
    store: &Store,
    frame: &str,
    progress: &wisp_dto::SwarmProgress,
    evidence: Option<&str>,
) -> Result<()> {
    let event = serde_json::json!({"kind":"ToolPresentation","frame_id":frame,"presentation_id":progress.id,
        "presentation_kind":wisp_dto::SWARM_PRESENTATION,"payload":progress});
    store
        .record_reader_progress(frame, &event.to_string(), evidence)
        .await
}

/// Resolve new references first. An invalid or cancelled read must leave
/// already recovered excerpts available to the next accepted message.
pub(super) async fn turn_evidence(
    job: Option<ReaderJob>,
    store: &Store,
    session: &crate::output::Session,
    request: &SendRequest,
) -> Result<Option<String>> {
    let fresh = match job {
        Some(job) => job.read(store, session, request).await?,
        None => None,
    };
    let pending = store.take_reader_evidence(&request.session_id).await?;
    Ok(match (fresh, pending) {
        (Some(fresh), Some(pending)) => Some(format!("{fresh}\n\n{pending}")),
        (fresh, pending) => fresh.or(pending),
    })
}

impl Server {
    pub async fn latest_swarm_progress(
        &self,
        project: &str,
        frame: &str,
    ) -> Result<Option<wisp_dto::SwarmProgress>> {
        if let Some(live) = self.live_conversation_swarm(project, frame).await? {
            return Ok(Some(live));
        }
        let Some(event) = self
            .0
            .store
            .load_latest_session_presentation(frame, wisp_dto::SWARM_PRESENTATION)
            .await?
        else {
            return Ok(None);
        };
        #[derive(serde::Deserialize)]
        struct Presentation {
            payload: wisp_dto::SwarmProgress,
        }
        let mut progress = serde_json::from_str::<Presentation>(&event)?.payload;
        if !progress.phase.terminal() {
            progress.phase = wisp_dto::SwarmPhase::Paused;
            for task in &mut progress.tasks {
                if matches!(
                    task.status,
                    wisp_dto::SwarmTaskStatus::Queued | wisp_dto::SwarmTaskStatus::Running
                ) {
                    task.status = wisp_dto::SwarmTaskStatus::Paused;
                }
            }
        }
        Ok(Some(progress))
    }

    /// During a turn the live copy is authoritative. Polling it never scans
    /// historical UI events in conversations that have no parallel work.
    pub async fn live_conversation_swarm(
        &self,
        project: &str,
        frame: &str,
    ) -> Result<Option<wisp_dto::SwarmProgress>> {
        self.own_conversation(project, frame).await?;
        Ok(self.swarm_progress(frame))
    }

    pub(super) async fn reader_job(
        &self,
        request: &SendRequest,
        options: &ConversationOptions,
        model: Option<&ModelConfig>,
    ) -> Result<Option<ReaderJob>> {
        let mut projects = Vec::new();
        let mut frames = Vec::new();
        for reference in &request.references {
            match reference {
                ComposerReferenceArg::Project { id } => projects.push(id.clone()),
                ComposerReferenceArg::Session { id } => frames.push(id.clone()),
                _ => {}
            }
        }
        if projects.is_empty() && frames.is_empty() {
            return Ok(None);
        }
        let sessions = self
            .reader_sources(&projects, &frames, &request.session_id)
            .await?;
        if sessions.is_empty() {
            return Ok(Some(ReaderJob {
                sessions,
                setup: None,
            }));
        }
        let setup = self
            .reader_setup(&request.session_id, &request.message, options, model)
            .await?;
        Ok(Some(ReaderJob {
            sessions,
            setup: Some(setup),
        }))
    }

    async fn reader_sources(
        &self,
        projects: &[String],
        frames: &[String],
        destination: &str,
    ) -> Result<Vec<SessionSearchResult>> {
        let sessions = resolve_reference_sessions(&self.0.store, projects, frames, destination)
            .await
            .map_err(anyhow::Error::msg)?;
        let privacy = self.privacy_mode().await?;
        ensure!(
            !privacy.active
                || sessions
                    .iter()
                    .all(|s| !privacy.project_ids.contains(&s.project_id)),
            "A referenced project is hidden in privacy mode"
        );
        Ok(sessions)
    }

    async fn reader_setup(
        &self,
        frame: &str,
        question: &str,
        options: &ConversationOptions,
        model: Option<&ModelConfig>,
    ) -> Result<ReaderSetup> {
        let reader = self.reader_model().await?;
        let saved = !reader.is_empty()
            && self
                .0
                .model
                .read()
                .unwrap()
                .settings()
                .profiles
                .iter()
                .any(|profile| profile.id == reader);
        let model = if let Some(model) = model.filter(|_| !saved) {
            model.clone()
        } else {
            let profile = if saved {
                reader
            } else {
                self.turn_profile(options).await
            };
            let mut selected = self.0.model.read().unwrap().pick(&profile)?;
            self.fresh_subscription(&mut selected, &self.provider_of(&profile))
                .await?;
            selected
        };
        let name = model.provider.model.clone();
        let mut cfg = model.provider.with_session_id(frame);
        let network = crate::network::load(&self.0.store).await;
        crate::network::route_model(&mut cfg.proxy, &network);
        cfg.thinking_enabled = Some(false);
        cfg.reasoning_effort = None;
        let retry = (cfg.max_tokens > READER_OUTPUT_TOKENS)
            .then(|| Arc::from((self.0.models)(cfg.clone())));
        cfg.max_tokens = cfg.max_tokens.min(READER_OUTPUT_TOKENS);
        ReaderSetup::new(
            Arc::from((self.0.models)(cfg)),
            retry,
            name,
            model.max_context as u64,
            question,
        )
        .map_err(anyhow::Error::msg)
    }

    /// Reread only the failed chunks selected in the displayed Reader batch.
    /// The accept lock makes the next turn wait until the evidence is durable.
    pub async fn retry_reader_tasks(
        &self,
        project: &str,
        frame: &str,
        batch: &str,
        tasks: Option<&[String]>,
    ) -> Result<()> {
        self.own_conversation(project, frame).await?;
        let session = self.session(frame);
        let _accept = session
            .accept
            .try_lock()
            .context("This conversation is busy")?;
        let admission = self.0.admission.read().await;
        ensure!(
            !self.0.shutting_down.load(Ordering::Relaxed),
            "Server is shutting down"
        );
        let _activity = self
            .0
            .project_locks
            .project(project)
            .try_read_owned()
            .map_err(|_| anyhow::anyhow!("This project is busy"))?;
        ensure!(
            !session.live.lock().unwrap().running,
            "Wait for the current turn to finish before retrying"
        );
        ensure!(
            !self.archived(frame).await? && self.subagent_parent(frame).await.is_none(),
            "This conversation is read-only"
        );
        self.ensure_not_frozen_branch(frame).await?;
        let (_, scope) = crate::explorations::service::working_project_in(
            &self.0.store,
            &self.0.config.data,
            frame,
        )
        .await
        .map_err(anyhow::Error::msg)?;
        // The read-only Reader may run in another mainline conversation while
        // a round is open. Its frozen source cannot accept new evidence.
        crate::explorations::service::conversation_project_write_locked(
            &self.0.store,
            &scope,
            Some(frame),
        )
        .await
        .map_err(anyhow::Error::msg)?;
        let progress = self
            .latest_swarm_progress(project, frame)
            .await?
            .context("No saved Reader batch")?;
        ensure!(
            progress.id == batch,
            "The displayed Reader batch has changed"
        );
        let (ids, targets, question) = plan_retry(&progress, tasks).map_err(anyhow::Error::msg)?;
        self.reader_sources(&[], &ids, frame).await?;
        let options = self.stored_options(frame).await?;
        let setup = self.reader_setup(frame, &question, &options, None).await?;
        let _permit = self
            .0
            .turns
            .clone()
            .try_acquire_owned()
            .context("Server is busy")?;
        session.cancel.store(false, Ordering::SeqCst);
        drop(admission);
        let previous = progress
            .tasks
            .iter()
            .filter(|t| ids.contains(&t.id))
            .cloned()
            .collect::<Vec<_>>();
        let reporter = wisp_core::swarm::SwarmReporter::resume(progress, &ids, |update| {
            session.update_swarm(update)
        });
        // Leave the last durable failed snapshot available after an interrupted
        // retry. It contains the original chunk indexes for another attempt.
        let result =
            retry_with_setup(&self.0.store, &setup, &targets, &session.cancel, &reporter).await;
        if let Err(error) = &result {
            // No evidence from this attempt was saved. Keep the same chunks
            // eligible even if cancellation interrupted a partially read task.
            for task in &previous {
                reporter.task(&task.id, |current| current.clone_from(task));
            }
            let phase = if session.cancel.load(Ordering::SeqCst) {
                wisp_dto::SwarmPhase::Cancelled
            } else {
                wisp_dto::SwarmPhase::Failed
            };
            reporter.phase(phase, error);
        }
        if let Err(error) = persist_progress(
            &self.0.store,
            frame,
            &reporter.snapshot(),
            result.as_ref().ok().map(String::as_str),
        )
        .await
        {
            // A disk failure must not leave the live UI claiming the missing
            // excerpts are ready. The database still has the previous batch.
            for task in &previous {
                reporter.task(&task.id, |current| current.clone_from(task));
            }
            reporter.phase(wisp_dto::SwarmPhase::Failed, &error.to_string());
            return Err(error);
        }
        result.map(drop).map_err(anyhow::Error::msg)
    }

    pub async fn cancel_reader_retry(&self, project: &str, frame: &str, batch: &str) -> Result<()> {
        self.own_conversation(project, frame).await?;
        let session = self.session(frame);
        let live = session.live.lock().unwrap();
        ensure!(
            !live.running
                && live
                    .swarm
                    .as_ref()
                    .is_some_and(|p| p.source == "reader" && p.id == batch && !p.phase.terminal()),
            "This Reader retry has ended"
        );
        session.cancel.store(true, Ordering::SeqCst);
        Ok(())
    }
}
