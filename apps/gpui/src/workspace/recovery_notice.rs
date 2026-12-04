use super::{Workspace, shell::icon_button};
use crate::{
    backend::receive,
    i18n::{fill, tr},
};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, StyledExt};
use wisp_dto::{ProjectDatabaseRecovery, ProjectDatabaseRecoveryKind};

fn description(recovery: &ProjectDatabaseRecovery) -> String {
    match recovery.kind {
        ProjectDatabaseRecoveryKind::Restored => fill(
            tr("Restored the project database from {}. Changes since that backup may be missing."),
            &[&recovery.copy_name.as_deref().unwrap_or(tr("Backup"))],
        ),
        ProjectDatabaseRecoveryKind::Rebuilt => tr(
            "Wisp rebuilt an empty project database. Your files are still in the project folder.",
        )
        .into(),
    }
}

impl Workspace {
    pub(super) fn recovery_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let notice = self
            .recoveries
            .iter()
            .find(|item| Some(&item.project_id) == self.state.project.as_ref())?;
        let id = notice.id;
        let project = notice.project_id.clone();
        let date = chrono::DateTime::from_timestamp(notice.occurred_at, 0)
            .map(|time| {
                time.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let detail = div()
            .v_flex()
            .flex_1()
            .min_w_0()
            .child(description(notice))
            .child(
                div()
                    .text_xs()
                    .child(fill(tr("Damaged database · {}"), &[&notice.damaged_path])),
            )
            .when_some(notice.backup_dir.as_ref(), |detail, folder| {
                detail.child(
                    div()
                        .text_xs()
                        .child(fill(tr("Backup folder · {}"), &[folder])),
                )
            })
            .child(div().text_xs().child(date));
        Some(div().h_flex().gap_2().p_2().border_b_1().border_color(cx.theme().border)
            .child(detail)
            .child(icon_button("recovery-guide", "book", "Database recovery guide").on_click(|_,_,cx| {
                let guide = match crate::i18n::current() {
                    crate::i18n::Locale::Zh => "https://github.com/xuzhougeng/wisp-science/blob/main/docs/upgrade-backups.zh-CN.md#项目数据库损坏时自动恢复",
                    crate::i18n::Locale::En => "https://github.com/xuzhougeng/wisp-science/blob/main/docs/upgrade-backups.md#a-damaged-project-database-is-restored-by-itself",
                };
                cx.open_url(guide);
            }))
            .child(icon_button("acknowledge-recovery","close","Acknowledge recovery").on_click(cx.listener(move |ws, _, window, cx| {
                let project = project.clone();
                let reply = ws.backend.acknowledge_database_recovery(project.clone(),id);
                cx.spawn_in(window,async move |this,cx| {
                    let result = receive(reply).await;
                    let _ = this.update_in(cx,|ws,window,cx| {
                        if ws.state.project.as_ref() != Some(&project) {return}
                        match result {
                            Ok(()) => {
                                ws.recoveries.retain(|r| r.id != id);
                                ws.load_sessions(window,cx);
                            }
                            Err(error) => ws.error = Some(error),
                        }
                        cx.notify();
                    });
                }).detach();
            }))))
    }
}

#[cfg(test)]
mod tests {
    use super::{ProjectDatabaseRecovery, ProjectDatabaseRecoveryKind, description};
    #[test]
    fn recovery_outcome_distinguishes_restore_from_rebuild() {
        let mut record = ProjectDatabaseRecovery {
            id: 1,
            project_id: "p".into(),
            occurred_at: 0,
            kind: ProjectDatabaseRecoveryKind::Restored,
            copy_name: Some("backup.sqlite".into()),
            damaged_path: "damaged".into(),
            backup_dir: None,
        };
        assert!(description(&record).contains("backup.sqlite"));
        record.kind = ProjectDatabaseRecoveryKind::Rebuilt;
        assert!(description(&record).contains("empty project database"));
    }
}
