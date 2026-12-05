//! Compiled workflow graphs shared by the native and legacy desktop hosts.
//! No UI or host state belongs here; callers apply their ordinary execution policy.
use serde_json::{json, Value};
use wisp_dto::WorkflowTemplate;

pub const LITERATURE_TEMPLATE_ID: &str = "literature_evidence_review";
pub const ROUNDTABLE_TEMPLATE_ID: &str = "roundtable";
pub const RESEARCH_DESIGN_TEMPLATE_ID: &str = "data_driven_research_design";
pub const METHOD_SEARCH_TEMPLATE_ID: &str = "develop_computational_method";
pub const IDS: [&str; 4] = [
    LITERATURE_TEMPLATE_ID,
    ROUNDTABLE_TEMPLATE_ID,
    RESEARCH_DESIGN_TEMPLATE_ID,
    METHOD_SEARCH_TEMPLATE_ID,
];

pub fn is_builtin(id: &str) -> bool {
    IDS.contains(&id)
}

pub fn template(id: &str) -> Option<WorkflowTemplate> {
    Some(match id {
        LITERATURE_TEMPLATE_ID => builtin_literature_template(),
        ROUNDTABLE_TEMPLATE_ID => builtin_roundtable_template(),
        RESEARCH_DESIGN_TEMPLATE_ID => builtin_research_design_template(),
        METHOD_SEARCH_TEMPLATE_ID => builtin_method_search_template(),
        _ => return None,
    })
}

pub fn templates() -> Vec<WorkflowTemplate> {
    IDS.iter()
        .map(|id| template(id).expect("compiled workflow id"))
        .collect()
}

fn evidence_schema(perspective: &str) -> Value {
    json!({
        "type": "object",
        "required": ["summary", "perspective", "papers", "gaps"],
        "properties": {
            "summary": { "type": "string" },
            "perspective": { "const": perspective },
            "papers": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["title", "authors", "year", "identifier", "url", "finding", "relevance", "limitations"],
                    "properties": {
                        "title": { "type": "string" },
                        "authors": { "type": "string" },
                        "year": { "type": ["integer", "null"] },
                        "identifier": { "type": "string" },
                        "url": { "type": "string" },
                        "finding": { "type": "string" },
                        "relevance": { "type": "string" },
                        "limitations": { "type": "string" }
                    }
                }
            },
            "gaps": { "type": "array", "items": { "type": "string" } }
        }
    })
}

fn synthesis_schema() -> Value {
    json!({
        "type": "object",
        "required": ["summary", "assessment", "supporting_evidence", "challenging_evidence", "papers", "caveats", "gaps"],
        "properties": {
            "summary": { "type": "string" },
            "assessment": { "type": "string" },
            "supporting_evidence": { "type": "array", "items": { "type": "string" } },
            "challenging_evidence": { "type": "array", "items": { "type": "string" } },
            "papers": { "type": "array", "items": { "type": "object" } },
            "caveats": { "type": "array", "items": { "type": "string" } },
            "gaps": { "type": "array", "items": { "type": "string" } }
        }
    })
}

fn literature_base_proposal() -> wisp_dto::DynamicAgentWorkflowProposal {
    let search_rules = "Use only the enabled and authorized literature connectors. \
        Search for real publications, verify titles and identifiers against tool results, and \
        never invent a paper. Do not write to the project. Prefer primary research and systematic \
        reviews; state when evidence is indirect or unavailable. Keep at most 8 of the most \
        relevant papers. Search narrowly, discard verbose tool excerpts after extracting the \
        citation and finding, and return the required JSON as soon as the evidence is sufficient; \
        do not spend the remaining budget on exhaustive searching.";
    wisp_dto::DynamicAgentWorkflowProposal {
        goal: "Review the literature evidence for a selected passage".into(),
        context: String::new(),
        approval_policy: wisp_dto::AgentApprovalPolicy::AutoSafe,
        tasks: vec![
            wisp_dto::DynamicAgentTaskProposal {
                id: "supporting_evidence".into(),
                instruction: format!(
                    "Independently find literature that supports the main testable claims in the \
                     selected passage. Extract the actual finding and explain its relevance. {search_rules}"
                ),
                depends_on: vec![],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["literature_search".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: Some(evidence_schema("supporting")),
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            wisp_dto::DynamicAgentTaskProposal {
                id: "challenging_evidence".into(),
                instruction: format!(
                    "Independently look for contradictory findings, boundary conditions, failed \
                     replications, and methodological critiques relevant to the selected passage. \
                     Do not merely repeat supporting papers. {search_rules}"
                ),
                depends_on: vec![],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["literature_search".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: Some(evidence_schema("challenging")),
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            wisp_dto::DynamicAgentTaskProposal {
                id: "synthesize".into(),
                instruction: "Synthesize the two dependency results into a balanced evidence \
                    review for the selected passage. Deduplicate papers by DOI, other identifier, \
                    or normalized title. Separate established evidence from inference, preserve \
                    disagreements, and clearly list unresolved gaps. Use only the supplied \
                    dependency results; do not perform another search."
                    .into(),
                depends_on: vec!["supporting_evidence".into(), "challenging_evidence".into()],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: Some(synthesis_schema()),
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
        ],
    }
}

fn builtin_literature_template() -> WorkflowTemplate {
    WorkflowTemplate {
        id: LITERATURE_TEMPLATE_ID.into(),
        name: "Literature evidence review".into(),
        description:
            "Two independent literature searches run in parallel before a dependent synthesis."
                .into(),
        proposal: literature_base_proposal(),
        builtin: true,
    }
}

fn roundtable_base_proposal() -> wisp_dto::DynamicAgentWorkflowProposal {
    let opening = "Provide an independent opening position from your assigned perspective. \
        State assumptions, supporting evidence, trade-offs, uncertainties, and one concrete \
        recommendation. Do not seek consensus yet.";
    let review = "Review both opening positions supplied as dependency results. Compare them, \
        identify agreements, conflicts, missing evidence, and failure modes, then give a revised \
        recommendation. Preserve meaningful disagreement instead of forcing consensus.";
    wisp_dto::DynamicAgentWorkflowProposal {
        goal: "Run a two-perspective roundtable and chair synthesis".into(),
        context: String::new(),
        approval_policy: wisp_dto::AgentApprovalPolicy::AutoSafe,
        tasks: vec![
            wisp_dto::DynamicAgentTaskProposal {
                id: "seat_1_opening".into(),
                instruction: format!(
                    "Act as the evidence-focused roundtable participant. {opening}"
                ),
                depends_on: vec![],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: None,
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            wisp_dto::DynamicAgentTaskProposal {
                id: "seat_2_opening".into(),
                instruction: format!("Act as the critical roundtable participant. {opening}"),
                depends_on: vec![],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: None,
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            wisp_dto::DynamicAgentTaskProposal {
                id: "seat_1_review".into(),
                instruction: format!("Continue from the evidence-focused perspective. {review}"),
                depends_on: vec!["seat_1_opening".into(), "seat_2_opening".into()],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: None,
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            wisp_dto::DynamicAgentTaskProposal {
                id: "seat_2_review".into(),
                instruction: format!("Continue from the critical perspective. {review}"),
                depends_on: vec!["seat_1_opening".into(), "seat_2_opening".into()],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: None,
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            wisp_dto::DynamicAgentTaskProposal {
                id: "chair_synthesis".into(),
                instruction: "Act as the neutral roundtable chair. Synthesize both second-round \
                    reviews into shared conclusions, unresolved disagreements, evidence gaps, a \
                    final recommendation with rationale, risks, and concrete next steps. Do not \
                    erase minority positions."
                    .into(),
                depends_on: vec!["seat_1_review".into(), "seat_2_review".into()],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: None,
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
        ],
    }
}

fn builtin_roundtable_template() -> WorkflowTemplate {
    WorkflowTemplate {
        id: ROUNDTABLE_TEMPLATE_ID.into(),
        name: "Roundtable".into(),
        description:
            "Two parallel perspectives cross-review each other before a neutral chair synthesis."
                .into(),
        proposal: roundtable_base_proposal(),
        builtin: true,
    }
}

fn research_design_schema() -> Value {
    let section = || json!({ "type": "array", "items": { "type": "string" } });
    json!({
        "type": "object",
        "required": [
            "data_observations_and_robustness",
            "literature_consensus_conflicts_and_gaps",
            "candidate_hypotheses_and_alternatives",
            "deductive_predictions",
            "discriminating_experiments_and_rescue",
            "failure_driven_hypothesis_iteration",
            "translation_feasibility_and_risks",
            "evidence_claim_matrix_and_priorities"
        ],
        "properties": {
            "data_observations_and_robustness": section(),
            "literature_consensus_conflicts_and_gaps": section(),
            "candidate_hypotheses_and_alternatives": section(),
            "deductive_predictions": section(),
            "discriminating_experiments_and_rescue": section(),
            "failure_driven_hypothesis_iteration": section(),
            "translation_feasibility_and_risks": section(),
            "evidence_claim_matrix_and_priorities": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["claim", "evidence", "source_tasks", "priority"],
                    "properties": {
                        "claim": { "type": "string" },
                        "evidence": { "type": "string" },
                        "source_tasks": { "type": "array", "items": { "type": "string" } },
                        "priority": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn research_design_base_proposal() -> wisp_dto::DynamicAgentWorkflowProposal {
    let task = |id: &str, instruction: &str, capability: &str| wisp_dto::DynamicAgentTaskProposal {
        id: id.into(),
        instruction: instruction.into(),
        depends_on: vec![],
        task_kind: wisp_dto::WorkflowTaskKind::Agent,
        run_activity: None,
        capabilities: vec![capability.into()],
        skill_ids: vec![],
        specialist_id: None,
        output_schema: None,
        isolated: false,
        model_id: None,
        executor: None,
        budget: None,
        timeout_secs: None,
    };
    wisp_dto::DynamicAgentWorkflowProposal {
        goal: "Create a data-driven research design from project observations and literature".into(),
        context: String::new(),
        approval_policy: wisp_dto::AgentApprovalPolicy::ReviewAll,
        tasks: vec![
            task(
                "data_analysis",
                "Assess the supplied omics observations, robustness, confounders, reproducibility requirements, and analyses needed to distinguish signal from artifact. Return an evidence module marked [workflow:data_analysis].",
                "code_run",
            ),
            task(
                "literature_landscape",
                "Find verified consensus, contradictions, gaps, and alternative explanations relevant to the proposed mechanism. Never invent citations. Return an evidence module marked [workflow:literature_landscape].",
                "literature_search",
            ),
            wisp_dto::DynamicAgentTaskProposal {
                id: "research_design".into(),
                instruction: "Synthesize the evidence modules into the required eight-part research design. Preserve upstream node evidence markers, avoid duplicate methodology, distinguish evidence from inference, and include falsification, rescue, and failure-driven iteration.".into(),
                depends_on: vec!["data_analysis".into(), "literature_landscape".into()],
                task_kind: wisp_dto::WorkflowTaskKind::Agent,
                run_activity: None,
                capabilities: vec!["reasoning".into()],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: Some(research_design_schema()),
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
        ],
    }
}

fn builtin_research_design_template() -> WorkflowTemplate {
    WorkflowTemplate {
        id: RESEARCH_DESIGN_TEMPLATE_ID.into(),
        name: "Data-driven research design".into(),
        description: "Parallel data and literature assessment followed by an eight-part, source-marked research design.".into(),
        proposal: research_design_base_proposal(),
        builtin: true,
    }
}

fn method_search_spec_schema() -> Value {
    json!({
        "type": "object",
        "required": ["method_search_spec_artifact_version_id", "audit_summary"],
        "properties": {
            "method_search_spec_artifact_version_id": {
                "type": "string",
                "minLength": 1
            },
            "audit_summary": {
                "type": "object",
                "required": ["baseline_primary", "noise_floor", "sentinel_reachable"],
                "properties": {
                    "baseline_primary": { "type": "number" },
                    "noise_floor": { "type": "number" },
                    "sentinel_reachable": { "const": true }
                }
            }
        }
    })
}

fn method_search_review_schema() -> Value {
    json!({
        "type": "object",
        "required": ["assessment", "selected_artifact_version_id", "limitations"],
        "properties": {
            "assessment": { "type": "string" },
            "selected_artifact_version_id": { "type": ["string", "null"] },
            "limitations": { "type": "array", "items": { "type": "string" } }
        }
    })
}

fn method_search_report_schema() -> Value {
    json!({
        "type": "object",
        "required": ["summary", "baseline", "selected_method", "verification", "limitations", "next_steps"],
        "properties": {
            "summary": { "type": "string" },
            "baseline": { "type": "object" },
            "selected_method": { "type": "object" },
            "verification": { "type": "object" },
            "limitations": { "type": "array", "items": { "type": "string" } },
            "next_steps": { "type": "array", "items": { "type": "string" } }
        }
    })
}

fn method_search_agent_task(
    id: &str,
    instruction: &str,
    depends_on: &[&str],
    capabilities: &[&str],
    output_schema: Option<Value>,
) -> wisp_dto::DynamicAgentTaskProposal {
    wisp_dto::DynamicAgentTaskProposal {
        id: id.into(),
        instruction: instruction.into(),
        depends_on: depends_on.iter().map(|value| (*value).into()).collect(),
        task_kind: wisp_dto::WorkflowTaskKind::Agent,
        run_activity: None,
        capabilities: capabilities.iter().map(|value| (*value).into()).collect(),
        skill_ids: vec![],
        specialist_id: None,
        output_schema,
        isolated: false,
        model_id: None,
        executor: None,
        budget: None,
        timeout_secs: None,
    }
}

fn method_search_base_proposal() -> wisp_dto::DynamicAgentWorkflowProposal {
    wisp_dto::DynamicAgentWorkflowProposal {
        goal: "Develop and independently verify a reusable computational method".into(),
        context: "Describe the scientific objective, project-local baseline source and editable Python symbol, evaluator or evaluation requirements, validation inputs, primary metric, hard guardrails, and final-verification data. The search never edits the project checkout and starts only after the frozen contract is reviewed in the Run detail surface.".into(),
        approval_policy: wisp_dto::AgentApprovalPolicy::ReviewAll,
        tasks: vec![
            method_search_agent_task(
                "literature_methods",
                "Find verified primary literature and established computational approaches relevant to the requested method. Extract bounded, actionable strategy ideas, cite exact sources, separate evidence from inference, and do not modify the project.",
                &[],
                &["literature_search"],
                None,
            ),
            method_search_agent_task(
                "data_audit",
                "Audit the declared project-local validation and final-verification data: ownership, paths, schema, split semantics, leakage risks, representativeness, checksums, and feasible guardrails. Read only; do not transform the data or run the search.",
                &[],
                &["project_read", "reasoning"],
                None,
            ),
            method_search_agent_task(
                "baseline_analysis",
                "Inspect the project-local baseline implementation and editable Python symbol. Record its exact signature, dependencies, likely bottlenecks, testability, and safe mutation boundary. Read only and do not apply candidate code to the checkout.",
                &[],
                &["project_read", "reasoning"],
                None,
            ),
            method_search_agent_task(
                "prepare_contract",
                "Using only the three dependency results and the Workflow context, construct or validate a deterministic project-local evaluator, then call the native prepare_method_search tool. Pass up to 16 exact literature/resource references as bounded strategy_sources with source_ref, title, summary, and category; do not ask the search loop to discover new data or literature. Use exactly 20 candidates, 14400 wall seconds, 120 evaluator seconds, and 5000000 cost microunits. The tool must pass baseline repetition, protected-input, and candidate-reachability audits. Return its exact method_search_spec_artifact_version_id and compact audit_summary; never substitute a path or paraphrased identifier.",
                &["literature_methods", "data_audit", "baseline_analysis"],
                &["code_run"],
                Some(method_search_spec_schema()),
            ),
            wisp_dto::DynamicAgentTaskProposal {
                id: "method_search".into(),
                instruction: "After the user reviews and starts the frozen contract, run the bounded Wisp-native candidate search and wait for its durable Run to finish.".into(),
                depends_on: vec!["prepare_contract".into()],
                task_kind: wisp_dto::WorkflowTaskKind::RunActivity,
                run_activity: Some(wisp_dto::RunActivityProposal {
                    activity: "method_search".into(),
                    context_id: "local".into(),
                    input_task_id: "prepare_contract".into(),
                    spec_output_pointer: "method_search_spec_artifact_version_id".into(),
                    max_candidates: 20,
                    max_wall_seconds: 14_400,
                    max_evaluator_seconds: 120,
                    max_cost_microunits: 5_000_000,
                }),
                capabilities: vec![],
                skill_ids: vec![],
                specialist_id: None,
                output_schema: None,
                isolated: false,
                model_id: None,
                executor: None,
                budget: None,
                timeout_secs: None,
            },
            method_search_agent_task(
                "verify_finalists",
                "Review the completed method-search Run, exact Run outputs, selected source, candidate history, and independent verification report. Check guardrails, reproducibility, lineage, validation-only versus verified status, and whether improvements exceed the audited noise floor. Do not modify or apply finalist code.",
                &["method_search"],
                &["project_read", "review"],
                Some(method_search_review_schema()),
            ),
            method_search_agent_task(
                "method_report",
                "Synthesize the frozen audit, completed Run result, and finalist review into a concise method card. Report the baseline, selected method ArtifactVersion, validation and final-verification evidence, guardrails, limitations, reproducibility instructions, and explicit next steps. Never claim verification when the Run is validation_only.",
                &["prepare_contract", "method_search", "verify_finalists"],
                &["reasoning"],
                Some(method_search_report_schema()),
            ),
        ],
    }
}

fn builtin_method_search_template() -> WorkflowTemplate {
    WorkflowTemplate {
        id: METHOD_SEARCH_TEMPLATE_ID.into(),
        name: "Develop computational method".into(),
        description: "Audit evidence and a baseline, freeze an evaluator contract, run a durable method search, then review and report verified finalists.".into(),
        proposal: method_search_base_proposal(),
        builtin: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builtin_workflow_literature_and_roundtable_keep_parallel_review_graphs() {
        let literature = template(LITERATURE_TEMPLATE_ID).unwrap();
        assert_eq!(literature.proposal.tasks.len(), 3);
        assert!(literature.proposal.tasks[..2]
            .iter()
            .all(|t| t.depends_on.is_empty() && t.capabilities == ["literature_search"]));
        assert_eq!(
            literature.proposal.tasks[2].depends_on,
            ["supporting_evidence", "challenging_evidence"]
        );
        assert_eq!(literature.proposal.tasks[2].capabilities, ["reasoning"]);
        let roundtable = template(ROUNDTABLE_TEMPLATE_ID).unwrap();
        assert_eq!(roundtable.proposal.tasks.len(), 5);
        for review in &roundtable.proposal.tasks[2..4] {
            assert_eq!(review.depends_on, ["seat_1_opening", "seat_2_opening"]);
        }
        assert_eq!(
            roundtable.proposal.tasks[4].depends_on,
            ["seat_1_review", "seat_2_review"]
        );
        for template in templates() {
            assert!(template.builtin);
            assert!(!template.description.is_empty());
            assert!(template.proposal.tasks.iter().all(|t| t.budget.is_none()
                && t.timeout_secs.is_none()
                && t.model_id.is_none()
                && t.executor.is_none()));
        }
    }
    #[test]
    fn builtin_workflow_design_keeps_source_marked_eight_section_output() {
        let design = template(RESEARCH_DESIGN_TEMPLATE_ID).unwrap();
        assert_eq!(design.proposal.tasks.len(), 3);
        assert_eq!(
            design.proposal.tasks[2].depends_on,
            ["data_analysis", "literature_landscape"]
        );
        let schema = design.proposal.tasks[2].output_schema.as_ref().unwrap();
        assert_eq!(schema["required"].as_array().unwrap().len(), 8);
        assert!(
            schema["properties"]["evidence_claim_matrix_and_priorities"]["items"]["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "source_tasks")
        );
        assert!(design.proposal.tasks[2]
            .instruction
            .contains("upstream node evidence markers"));
    }
    #[test]
    fn builtin_workflow_method_search_keeps_frozen_contract_and_review_budget() {
        let method = template(METHOD_SEARCH_TEMPLATE_ID).unwrap();
        assert_eq!(
            method.proposal.approval_policy,
            wisp_dto::AgentApprovalPolicy::ReviewAll
        );
        let tasks = method.proposal.tasks;
        assert_eq!(tasks.len(), 7);
        assert!(tasks[..3].iter().all(|t| t.depends_on.is_empty()));
        assert_eq!(
            tasks[3].depends_on,
            ["literature_methods", "data_audit", "baseline_analysis"]
        );
        let activity = tasks[4].run_activity.as_ref().unwrap();
        assert_eq!(activity.input_task_id, "prepare_contract");
        assert_eq!(activity.context_id, "local");
        assert_eq!(
            activity.spec_output_pointer,
            "method_search_spec_artifact_version_id"
        );
        assert_eq!(
            (
                activity.max_candidates,
                activity.max_wall_seconds,
                activity.max_evaluator_seconds,
                activity.max_cost_microunits
            ),
            (20, 14_400, 120, 5_000_000)
        );
        assert_eq!(tasks[5].depends_on, ["method_search"]);
        assert_eq!(
            tasks[6].depends_on,
            ["prepare_contract", "method_search", "verify_finalists"]
        );
    }
}
