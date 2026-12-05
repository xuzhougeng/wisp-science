//! Read-only side answers use the shared evidence selector and DTOs.
use anyhow::{bail, ensure, Context, Result};
use wisp_app::side_evidence;
use wisp_app::side_question::Intent;
pub use wisp_dto::{SideChatEvidence as Source, SideChatResponse as Answer};
use wisp_llm::{Message, Provider};

pub(crate) const QUESTION_LIMIT: usize = 4_000;
pub(crate) const EARLIER: usize = 8;
pub(crate) const WAIT: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub question: String,
    pub answer: String,
}

pub(crate) fn checked_question(question: &str) -> Result<&str> {
    let question = question.trim();
    ensure!(!question.is_empty(), "Type a question first");
    ensure!(
        question.chars().count() <= QUESTION_LIMIT,
        "A side question is at most {QUESTION_LIMIT} characters"
    );
    Ok(question)
}

/// The Run card is an explicit read-only inspection request. Keep the live
/// record and any server result together; a failed inspection remains a source
/// so the answer cannot imply that remote outputs were successfully checked.
pub(crate) async fn run_sources(
    manager: &wisp_runs::RunManager,
    store: &wisp_store::Store,
    run: &wisp_store::RunRecord,
) -> Vec<Source> {
    let mut evidence = vec![side_evidence::run_evidence(
        run,
        chrono::Utc::now().timestamp(),
    )];
    if run.kind == "ssh_direct" && run.cleaned_at.is_none() {
        let report = manager.inspect_run_server(store, run).await;
        evidence.push(side_evidence::run_server_evidence(&run.id, report));
    }
    evidence
}

/// Previous side exchanges provide conversational continuity, not evidence.
/// Only the frozen selected sources in the final message support the answer.
pub(crate) fn request(
    session: &str,
    snapshot_version: i64,
    intent: &Intent,
    sources: &[Source],
    earlier: &[Exchange],
    question: &str,
) -> Vec<Message> {
    let mut request = vec![Message::system(format!(
        "{} Previous side exchanges are context for the question, not factual evidence.",
        side_evidence::SYSTEM_PROMPT
    ))];
    for exchange in &earlier[earlier.len().saturating_sub(EARLIER)..] {
        request.push(Message::user(exchange.question.trim()));
        request.push(Message::assistant(exchange.answer.trim()));
    }
    request.push(Message::user(side_evidence::answer_prompt(
        session,
        snapshot_version,
        question,
        sources,
        intent,
    )));
    request
}

pub(crate) async fn ask(model: &dyn Provider, request: &[Message]) -> Result<String> {
    let reply = tokio::time::timeout(WAIT, model.complete(request, &[]))
        .await
        .context("The model did not answer within two minutes")??;
    let answer = reply.content.trim();
    if answer.is_empty() {
        bail!("The model gave no answer");
    }
    Ok(answer.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_keeps_bounded_side_exchanges_and_only_selected_evidence() {
        let exchanges = (0..12)
            .map(|n| Exchange {
                question: format!(" q{n} "),
                answer: format!("a{n}"),
            })
            .collect::<Vec<_>>();
        let evidence = Source {
            source_id: "message-20".into(),
            event_seq: None,
            message_seq: Some(20),
            turn: 2,
            role: "assistant".into(),
            excerpt: "Use SQLite.".into(),
            relevance: "Latest conversation state".into(),
        };
        let request = request(
            "s",
            20,
            &Intent::fallback(vec![]),
            &[evidence],
            &exchanges,
            "why?",
        );
        assert_eq!(request.len(), 2 + EARLIER * 2);
        assert_eq!(request[1].content.as_text(), "q4");
        let prompt = request.last().unwrap().content.as_text();
        assert!(prompt.contains("[S1] source=message-20"));
        assert!(prompt.contains("Snapshot version: 20"));
        assert!(prompt.contains("Use SQLite."));
        assert!(!prompt.contains("<conversation>"));
        assert!(request[0]
            .content
            .as_text()
            .contains("not factual evidence"));
        assert!(checked_question(" ").is_err());
        assert!(checked_question(&"文".repeat(4_001)).is_err());
        assert_eq!(checked_question(" why? ").unwrap(), "why?");
    }
    struct InspectionRunner {
        calls: std::sync::Mutex<Vec<(wisp_runs::RunCommand, std::time::Duration)>>,
        result: std::result::Result<wisp_runs::RunCommandOutput, String>,
    }

    #[async_trait::async_trait]
    impl wisp_runs::RunCommandRunner for InspectionRunner {
        async fn run(
            &self,
            command: wisp_runs::RunCommand,
            timeout: std::time::Duration,
        ) -> std::result::Result<wisp_runs::RunCommandOutput, String> {
            self.calls.lock().unwrap().push((command, timeout));
            self.result.clone()
        }
    }

    async fn inspection_fixture() -> (tempfile::TempDir, wisp_store::Store, wisp_store::RunRecord) {
        let temp = tempfile::tempdir().unwrap();
        let store = wisp_store::Store::open(&temp.path().join("store.sqlite"))
            .await
            .unwrap();
        store
            .create_project("p", "Fixture", &temp.path().to_string_lossy())
            .await
            .unwrap();
        store
            .create_frame("f", "p", "OPERON", "test")
            .await
            .unwrap();
        let mut run = wisp_store::RunRecord::new(
            "remote-inspection",
            "p",
            "ssh:fixture",
            "Alignment",
            "ssh_direct",
        );
        run.frame_id = Some("f".into());
        run.status = wisp_store::RunStatus::Running;
        run.command = Some("python analysis.py --out /data/results".into());
        run.stdout_tail = Some("Saved output tail".into());
        run.remote_workdir = Some("~/.wisp-science/runs/remote-inspection".into());
        run.remote_handle_json = Some(
            serde_json::json!({
                "kind":"ssh_direct", "connection":{"alias":"fixture"},
                "workdir":".wisp-science/runs/remote-inspection", "token":"fixture-token",
                "inputs_staged":true, "pgid":4242, "start_time":99
            })
            .to_string(),
        );
        store.create_run(&run).await.unwrap();
        (temp, store, run)
    }

    #[tokio::test]
    async fn run_inspection_adds_live_server_evidence_without_changing_the_run() {
        let (_temp, store, run) = inspection_fixture().await;
        let runner = std::sync::Arc::new(InspectionRunner {
            calls: Default::default(),
            result: Ok(wisp_runs::RunCommandOutput { exit_code: 0, stderr: String::new(),
                stdout: "motd\n__WISP_INSPECT__\nprocesses in the Run process group: 1 running\nfiles written since the Run started: 1 found\nresults/counts.tsv\n__WISP_INSPECT_DONE__\n".into() }),
        });
        let manager = wisp_runs::RunManager::with_runner(runner.clone());
        let evidence = run_sources(&manager, &store, &run).await;
        assert_eq!(evidence.len(), 2);
        assert_eq!(evidence[0].source_id, "run-remote-inspection");
        assert!(evidence[0].excerpt.contains("Saved output tail"));
        assert_eq!(evidence[1].source_id, "run-remote-inspection-server");
        assert_eq!(evidence[1].role, "server");
        assert_eq!(evidence[1].relevance, "Live server inspection");
        assert!(evidence[1].excerpt.contains("results/counts.tsv"));
        assert!(!evidence[1].excerpt.contains("motd"));
        let prompt = request(
            "f",
            0,
            &Intent::run(),
            &evidence,
            &[],
            "Are the outputs there?",
        );
        assert!(prompt
            .last()
            .unwrap()
            .content
            .as_text()
            .contains("[S2] source=run-remote-inspection-server"));
        let saved = store.get_run(&run.id).await.unwrap().unwrap();
        assert_eq!(saved.status, run.status);
        assert_eq!(saved.stdout_tail, run.stdout_tail);
        assert_eq!(saved.last_polled_at, run.last_polled_at);
        assert!(saved.harvested_at.is_none() && saved.cleaned_at.is_none());
        assert_eq!(store.max_message_seq("f").await.unwrap(), 0);
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.program, "ssh");
        assert_eq!(calls[0].1, std::time::Duration::from_secs(20));
        let script = calls[0].0.stdin.as_deref().unwrap();
        assert!(script.contains("fixture-token") && script.contains("4242"));
        assert!(!script.contains("rm ") && !script.contains("kill"));
    }

    #[tokio::test]
    async fn run_inspection_failure_stays_explicit_and_local_or_cleaned_runs_never_connect() {
        let (_temp, store, mut run) = inspection_fixture().await;
        let runner = std::sync::Arc::new(InspectionRunner {
            calls: Default::default(),
            result: Err("fixture SSH timeout".into()),
        });
        let manager = wisp_runs::RunManager::with_runner(runner.clone());
        let evidence = run_sources(&manager, &store, &run).await;
        assert_eq!(evidence.len(), 2);
        assert_eq!(evidence[1].relevance, "Server inspection failed");
        assert!(evidence[1].excerpt.contains("could not be inspected"));
        assert!(evidence[1].excerpt.contains("fixture SSH timeout"));
        run.cleaned_at = Some(1);
        assert_eq!(run_sources(&manager, &store, &run).await.len(), 1);
        run.cleaned_at = None;
        run.kind = "local".into();
        assert_eq!(run_sources(&manager, &store, &run).await.len(), 1);
        assert_eq!(runner.calls.lock().unwrap().len(), 1);
    }
}
