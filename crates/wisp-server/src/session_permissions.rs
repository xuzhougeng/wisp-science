//! Live, per-conversation authorization. Never restored from saved options.
use crate::Server;
use anyhow::{ensure, Result};
use wisp_dto::native_conversations::SessionPermission;

impl Server {
    async fn require_session_permission_target(&self, project: &str, frame: &str) -> Result<()> {
        self.own_conversation(project, frame).await?;
        ensure!(
            self.delegated_batch_of(frame).await.is_none(),
            "Batch/workflow permissions belong to their reviewed plan"
        );
        if self.subagent_parent(frame).await.is_some() {
            self.require_subagent_permission_target(project, frame)
                .await?;
        }
        ensure!(
            !self.archived(frame).await?,
            "Archived conversations cannot change permissions"
        );
        self.ensure_not_frozen_branch(frame).await?;
        Ok(())
    }

    pub(crate) async fn session_permission_state(
        &self,
        project: &str,
        frame: &str,
    ) -> Option<SessionPermission> {
        self.require_session_permission_target(project, frame)
            .await
            .ok()?;
        Some(self.session(frame).live.lock().unwrap().session_permission)
    }

    /// Explicit user authorization for one conversation, including a watched
    /// child. Changes apply to pending and future operations until host exit;
    /// restricted turns still require review. Not exposed as an agent tool.
    pub async fn set_session_permission(
        &self,
        project: &str,
        frame: &str,
        enabled: bool,
    ) -> Result<SessionPermission> {
        let _admission = self.0.admission.read().await;
        let session = self.session(frame);
        let _accept = session.accept.lock().await;
        self.require_session_permission_target(project, frame)
            .await?;
        Ok(session.set_session_permission(enabled))
    }

    pub(crate) fn copy_session_permissions(&self, source: &str, target: &str) {
        let (enabled, allowed) = {
            let source = self.session(source);
            let live = source.live.lock().unwrap();
            (live.session_permission.enabled, live.allowed_tools.clone())
        };
        let target = self.session(target);
        target.set_session_permission(enabled);
        target.live.lock().unwrap().allowed_tools = allowed;
    }
}
