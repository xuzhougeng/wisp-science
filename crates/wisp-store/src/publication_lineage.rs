//! What the publication page says about where a piece of evidence came
//! from: the run that made it, that run's inputs and code, whether its
//! environment was captured, and how exact the lineage is. A result made in
//! a conversation rather than by a run is traced to the execution recorded
//! there. Shared by the WebView's publication workspace and the embedded
//! host.

use crate::{
    canonical_json_sha256, workspace_path_of, ArtifactCaptureTiming, ArtifactVersionContext,
    EvidenceBinding, EvidenceSourceKind, LineageBasis, LineageConfidence, ProducingExecution,
    Store,
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct PublicationLineageSummary {
    pub binding_id: String,
    pub source_label: String,
    pub quality: LineageConfidence,
    pub bases: Vec<LineageBasis>,
    pub exact_version_id: Option<String>,
    pub version_number: Option<i64>,
    pub checksum: Option<String>,
    pub capture_timing: Option<ArtifactCaptureTiming>,
    pub producing_run_id: Option<String>,
    pub producing_run_title: Option<String>,
    /// The conversation execution that made the result, when no run did.
    pub producing_execution_id: Option<String>,
    /// The conversation that execution ran in, by id and by title.
    pub producing_session_id: Option<String>,
    pub producing_session_title: Option<String>,
    /// The project-relative path of the result.
    pub path: Option<String>,
    pub input_labels: Vec<String>,
    pub code_labels: Vec<String>,
    pub run_input_count: usize,
    pub run_output_count: usize,
    pub code_snapshot_count: usize,
    pub environment_captured: bool,
}

/// Whether a run's environment snapshot names the interpreter that ran the
/// code and its packages, the way a Python or R session reports them.
///
/// The settings of the context and of the host that a run is launched with
/// never do: the versions in there, from probing the context or checking it
/// before the run, are of the context's default interpreter, and nobody knows
/// whether the command started that one. What counts is what the Python and R
/// that the job started said about themselves (`interpreters`), and only when
/// every language the run started is among them and none was left out.
pub fn environment_captured(snapshot: &str) -> bool {
    let Ok(snapshot) = serde_json::from_str::<serde_json::Value>(snapshot) else {
        return false;
    };
    let named = |report: &serde_json::Value| {
        report["version"]
            .as_str()
            .is_some_and(|version| !version.trim().is_empty())
            && report["packages"].is_array()
    };
    let told = &snapshot["interpreters"];
    named(&snapshot)
        || (told["complete"] == true
            && told["unreported"].as_array().is_some_and(Vec::is_empty)
            && told["reports"]
                .as_array()
                .is_some_and(|reports| !reports.is_empty() && reports.iter().all(named)))
}

/// The execution in a conversation that made a result no run claims.
pub async fn recorded_execution(
    store: &Store,
    result: &ArtifactVersionContext,
) -> anyhow::Result<Option<ProducingExecution>> {
    if result.version.producing_run_id.is_some() {
        return Ok(None);
    }
    let Some(path) = result.logical_key.as_deref().and_then(workspace_path_of) else {
        return Ok(None);
    };
    store
        .producing_execution(
            &result.project_id,
            path,
            result.version.checksum.as_deref(),
            result.version.created_at,
        )
        .await
}

pub async fn lineage_summary(
    store: &Store,
    binding: &EvidenceBinding,
) -> anyhow::Result<PublicationLineageSummary> {
    let mut source_label = binding.source_id.clone();
    let mut exact_version_id = None;
    let mut version_number = None;
    let mut checksum = None;
    let mut capture_timing = None;
    let mut producing_run_id = binding.run_id.clone();
    let mut producing_run_title = None;
    let mut input_labels = Vec::new();
    let mut code_labels = Vec::new();
    let mut environment = false;
    let mut anchored = false;
    let mut path = None;
    let mut execution = None;

    if let Some(version_id) = binding.artifact_version_id.as_deref() {
        if let Some(context) = store.get_artifact_version_context(version_id).await? {
            execution = recorded_execution(store, &context).await?;
            path = context
                .logical_key
                .as_deref()
                .and_then(workspace_path_of)
                .map(str::to_owned);
            source_label = context.filename;
            exact_version_id = Some(context.version.id);
            version_number = Some(context.version.version_number);
            checksum = context.version.checksum;
            capture_timing = Some(context.version.capture_timing);
            producing_run_id = context.version.producing_run_id;
        }
    } else if matches!(
        binding.source_kind,
        EvidenceSourceKind::ExecutionLog
            | EvidenceSourceKind::MessageSpan
            | EvidenceSourceKind::ToolCall
            | EvidenceSourceKind::CodeCell
            | EvidenceSourceKind::ExternalResource
    ) {
        if let Ok(snapshot) =
            serde_json::from_str::<serde_json::Value>(&binding.source_snapshot_json)
        {
            anchored = snapshot.get("anchor").is_some_and(|anchor| {
                snapshot
                    .get("anchor_sha256")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|hash| hash == canonical_json_sha256(anchor).1)
            });
            source_label = match binding.source_kind {
                EvidenceSourceKind::MessageSpan => snapshot
                    .pointer("/anchor/text_snapshot")
                    .and_then(serde_json::Value::as_str)
                    .map(|text| text.chars().take(80).collect())
                    .unwrap_or(source_label),
                EvidenceSourceKind::ToolCall => snapshot
                    .pointer("/anchor/name")
                    .and_then(serde_json::Value::as_str)
                    .map(|name| format!("Tool result: {name}"))
                    .unwrap_or(source_label),
                EvidenceSourceKind::ExecutionLog | EvidenceSourceKind::CodeCell => {
                    let language = snapshot
                        .pointer("/anchor/language")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Execution");
                    let cell = snapshot
                        .pointer("/anchor/cell_index")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or_default();
                    format!("{language} cell {cell}")
                }
                EvidenceSourceKind::ExternalResource => snapshot
                    .pointer("/anchor/uri")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .unwrap_or(source_label),
                _ => source_label,
            };
        }
    }

    let mut bases = Vec::new();
    let mut run_input_count = 0;
    let mut run_output_count = 0;
    let mut code_snapshot_count = 0;
    let mut quality = if anchored {
        LineageConfidence::Exact
    } else {
        LineageConfidence::Uncertain
    };
    if let Some(run_id) = producing_run_id.as_deref() {
        if let Some(run) = store.get_run(run_id).await? {
            producing_run_title = Some(run.title.clone());
            source_label = if binding.source_kind == EvidenceSourceKind::Run {
                run.title.clone()
            } else {
                source_label
            };
            environment |= environment_captured(&run.env_snapshot_json);
            let inputs = store.list_run_inputs(run_id).await?;
            let outputs = store.list_run_outputs(run_id).await?;
            let code = store.list_run_code_snapshots(run_id).await?;
            input_labels = inputs
                .iter()
                .map(|input| input.source_ref.clone())
                .collect();
            code_labels = code
                .iter()
                .map(|code| {
                    code.source_path
                        .clone()
                        .unwrap_or_else(|| code.source_kind.clone())
                })
                .collect();
            run_input_count = inputs.len();
            run_output_count = outputs.len();
            code_snapshot_count = code.len();
            for input in &inputs {
                if !bases.contains(&input.basis) {
                    bases.push(input.basis);
                }
            }
            quality = if inputs
                .iter()
                .any(|input| input.confidence == LineageConfidence::Uncertain)
            {
                LineageConfidence::Uncertain
            } else if !inputs.is_empty()
                && inputs
                    .iter()
                    .all(|input| input.confidence == LineageConfidence::Exact)
                && !code.is_empty()
                && environment
            {
                LineageConfidence::Exact
            } else {
                LineageConfidence::Likely
            };
        }
    } else if let Some(execution) = &execution {
        environment |= execution.log.environment_known();
        input_labels = execution.log.files_read.clone();
        code_labels = vec![format!(
            "{} #{}",
            execution.log.language, execution.log.cell_index
        )];
        run_input_count = execution.log.files_read.len();
        run_output_count = execution.log.files_written.len();
        code_snapshot_count = 1;
        bases.push(LineageBasis::Observed);
        // Only the content says which of several executions made the file.
        quality = if execution.content_matched && environment {
            LineageConfidence::Exact
        } else {
            LineageConfidence::Likely
        };
    }

    Ok(PublicationLineageSummary {
        binding_id: binding.id.clone(),
        source_label,
        quality,
        bases,
        exact_version_id,
        version_number,
        checksum,
        capture_timing,
        producing_run_id,
        producing_run_title,
        producing_execution_id: execution.as_ref().map(|found| found.log.id.clone()),
        producing_session_id: execution.as_ref().map(|found| found.log.frame_id.clone()),
        producing_session_title: execution.and_then(|found| found.conversation),
        path,
        input_labels,
        code_labels,
        run_input_count,
        run_output_count,
        code_snapshot_count,
        environment_captured: environment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ArtifactMaterialization, ArtifactVersionDraft, EvidenceBindingDraft,
        EvidenceSelectionState, EvidenceVisibility, RunRecord,
    };

    #[test]
    fn an_environment_counts_as_captured_only_with_an_interpreter_and_its_packages() {
        for (snapshot, captured) in [
            ("{}", false),
            ("[]", false),
            ("null", false),
            ("  ", false),
            ("not json", false),
            (r#"{"version":"4.5.1"}"#, false),
            (r#"{"version":" ","packages":[]}"#, false),
            // What a run keeps, with a probed and a preflighted interpreter.
            (
                r#"{"schema_version":2,
                    "context":{"id":"local","kind":"local","config":{},
                               "capabilities":{"python_version":"Python 3.12.2"}},
                    "process":{"LANG":"C"},
                    "wisp_host":{"os":"linux","arch":"x86_64"},
                    "preflight":{"language":"python","checks":[]}}"#,
                false,
            ),
            (
                r#"{"language":"r","version":"4.5.1","platform":"",
                    "packages":[{"name":"ggplot2","version":"3.5.2"}]}"#,
                true,
            ),
            // What the interpreters of a run said, beside its settings.
            (
                r#"{"schema_version":2,"context":{"id":"hpc"},
                    "interpreters":{"complete":true,"unreported":[],"reports":[
                      {"language":"python","version":"3.11.6","packages":[]},
                      {"language":"r","version":"4.3.2",
                       "packages":[{"name":"Seurat","version":"5.0.1"}]}]}}"#,
                true,
            ),
            // The run started R as well, and R said nothing.
            (
                r#"{"interpreters":{"complete":true,"unreported":["r"],"reports":[
                      {"language":"python","version":"3.11.6","packages":[]}]}}"#,
                false,
            ),
            // More interpreters than were read back.
            (
                r#"{"interpreters":{"complete":false,"unreported":[],"reports":[
                      {"language":"python","version":"3.11.6","packages":[]}]}}"#,
                false,
            ),
            // No interpreter said anything, as for a run of other programs.
            (
                r#"{"interpreters":{"complete":true,"unreported":[],"reports":[]}}"#,
                false,
            ),
            (
                r#"{"interpreters":{"complete":true,"unreported":[],"reports":[
                      {"language":"python","version":"3.11.6"}]}}"#,
                false,
            ),
        ] {
            assert_eq!(environment_captured(snapshot), captured, "{snapshot}");
        }
    }

    #[tokio::test]
    async fn a_result_and_a_run_are_traced_to_the_run_that_made_them() {
        let path = std::env::temp_dir().join(format!(
            "wisp_publication_lineage_{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        let store = Store::open(&path).await.unwrap();
        store.create_project("p", "p", "").await.unwrap();
        store.create_frame("f", "p", "OPERON", "m").await.unwrap();
        let settings = serde_json::json!({
            "context": { "id": "local", "capabilities": { "python_version": "Python 3.12.2" } },
            "process": { "LANG": "C" },
        });
        let mut run = RunRecord::new("run", "p", "local", "Fit", "command");
        run.env_snapshot_json = settings.to_string();
        store.create_run(&run).await.unwrap();
        let settings = store
            .record_run_environment_snapshot("run", Some("local"), &settings)
            .await
            .unwrap();
        let version = store
            .save_artifact_version(&ArtifactVersionDraft {
                version_id: None,
                artifact_id: crate::logical_artifact_id("p", "figure:main"),
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: "main.png".into(),
                content_type: "image/png".into(),
                storage_path: "snapshots/main.png".into(),
                logical_key: Some("figure:main".into()),
                size_bytes: Some(8),
                checksum: Some("a".repeat(64)),
                producing_run_id: Some("run".into()),
                env_snapshot_hash: Some(settings),
                materialization: ArtifactMaterialization::Snapshot,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap();
        store
            .create_publication("paper", "p", "Paper", "")
            .await
            .unwrap();
        store
            .create_publication_revision("draft", "paper", None, "v1")
            .await
            .unwrap();
        let bind = |id: &str, source_kind, source_id: &str| EvidenceBindingDraft {
            id: id.into(),
            revision_id: "draft".into(),
            item_id: None,
            source_kind,
            source_id: source_id.into(),
            purpose: String::new(),
            supported_claim_item_id: None,
            selection_state: EvidenceSelectionState::Selected,
            visibility: EvidenceVisibility::Private,
        };
        let result = store
            .save_evidence_binding(&bind(
                "of-result",
                EvidenceSourceKind::ArtifactVersion,
                &version,
            ))
            .await
            .unwrap();
        let summary = lineage_summary(&store, &result).await.unwrap();
        assert_eq!(summary.source_label, "main.png");
        assert_eq!(summary.version_number, Some(1));
        assert_eq!(summary.checksum, Some("a".repeat(64)));
        assert_eq!(
            summary.capture_timing,
            Some(ArtifactCaptureTiming::AtCreation)
        );
        assert_eq!(summary.producing_run_id.as_deref(), Some("run"));
        assert_eq!(summary.producing_run_title.as_deref(), Some("Fit"));
        // No inputs were recorded for the run, and the settings of its
        // context are no environment, though the result names them.
        assert_eq!(summary.quality, LineageConfidence::Likely);
        assert!(!summary.environment_captured);
        assert_eq!(summary.run_input_count, 0);
        assert_eq!(summary.code_labels.len(), summary.code_snapshot_count);

        let run = store
            .save_evidence_binding(&bind("of-run", EvidenceSourceKind::Run, "run"))
            .await
            .unwrap();
        let summary = lineage_summary(&store, &run).await.unwrap();
        assert_eq!(summary.source_label, "Fit");
        assert_eq!(summary.exact_version_id, None);
        assert_eq!(summary.producing_run_id.as_deref(), Some("run"));
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn a_result_without_a_run_is_traced_to_the_conversation_that_made_it() {
        let store = Store::open(std::path::Path::new(":memory:")).await.unwrap();
        store.create_project("p", "p", "").await.unwrap();
        store.create_frame("f", "p", "OPERON", "m").await.unwrap();
        store
            .insert_execution_log(&crate::ExecLog {
                id: "cell".into(),
                frame_id: "f".into(),
                cell_index: 4,
                tool: "python".into(),
                language: "python".into(),
                source: "plot()".into(),
                stdout: String::new(),
                stderr: String::new(),
                exit_status: "ok".into(),
                wall_s: None,
                files_written: vec!["figures/a.png".into()],
                files_read: vec!["data/counts.csv".into()],
                env_hash: None,
            })
            .await
            .unwrap();
        store
            .create_publication("paper", "p", "Paper", "")
            .await
            .unwrap();
        store
            .create_publication_revision("draft", "paper", None, "v1")
            .await
            .unwrap();
        let version = store
            .save_artifact_version(&ArtifactVersionDraft {
                version_id: None,
                artifact_id: crate::logical_artifact_id("p", "path:figures/a.png"),
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: "a.png".into(),
                content_type: "image/png".into(),
                storage_path: "snapshots/a.png".into(),
                logical_key: Some("path:figures/a.png".into()),
                size_bytes: Some(8),
                checksum: Some("a".repeat(64)),
                producing_run_id: None,
                env_snapshot_hash: None,
                materialization: ArtifactMaterialization::Snapshot,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap();
        let binding = store
            .save_evidence_binding(&EvidenceBindingDraft {
                id: "figure".into(),
                revision_id: "draft".into(),
                item_id: None,
                source_kind: EvidenceSourceKind::ArtifactVersion,
                source_id: version,
                purpose: String::new(),
                supported_claim_item_id: None,
                selection_state: EvidenceSelectionState::Selected,
                visibility: EvidenceVisibility::Private,
            })
            .await
            .unwrap();
        let summary = lineage_summary(&store, &binding).await.unwrap();
        assert_eq!(summary.producing_run_id, None);
        assert_eq!(summary.producing_execution_id.as_deref(), Some("cell"));
        assert_eq!(summary.producing_session_id.as_deref(), Some("f"));
        assert_eq!(summary.path.as_deref(), Some("figures/a.png"));
        assert_eq!(summary.input_labels, ["data/counts.csv"]);
        assert_eq!(summary.run_input_count, 1);
        assert_eq!(summary.code_labels, ["python #4"]);
        // Matched by path and time alone, so never exact.
        assert_eq!(summary.quality, LineageConfidence::Likely);

        let left = |content: &str| crate::ExecutionFile {
            path: "figures/a.png".into(),
            sha256: content.repeat(64),
            size_bytes: 8,
        };
        store
            .record_execution_outputs("cell", &[left("a")])
            .await
            .unwrap();
        // The content matches, but nobody recorded what the code ran in.
        let summary = lineage_summary(&store, &binding).await.unwrap();
        assert!(!summary.environment_captured);
        assert_eq!(summary.quality, LineageConfidence::Likely);

        store
            .record_execution_outputs("cell", &[left("b")])
            .await
            .unwrap();
        // It is known now that this code left something else there.
        let summary = lineage_summary(&store, &binding).await.unwrap();
        assert_eq!(summary.producing_execution_id, None);
        assert_eq!(summary.quality, LineageConfidence::Uncertain);
    }
}
