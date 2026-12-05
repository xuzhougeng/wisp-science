//! Workflows as Settings words them, and the bookkeeping of a task list
//! in which a task may only need tasks listed before it.
use wisp_server::desktop::{Workflow, WorkflowAgentSettings, WorkflowApproval};

use crate::i18n::{fill, tr};

/// Compiled templates stay pinned; the editor creates an independent copy.
pub fn editable_copy(workflow: &Workflow) -> Workflow {
    let mut editable = workflow.clone();
    if workflow.is_builtin() {
        editable.id.clear();
        editable.name = fill(tr("{} (copy)"), &[&workflow.name]);
    }
    editable
}

/// One open conversion panel and at most one model request. Results and
/// progress are scoped to both the project and this opening of the panel.
#[derive(Default)]
pub struct SkillConversion {
    panel: Option<(uuid::Uuid, String)>,
    request: Option<(String, tokio::task::AbortHandle)>,
    pub stage: Option<wisp_dto::WorkflowConversionStage>,
}

impl SkillConversion {
    pub fn open(&mut self, project: String) -> uuid::Uuid {
        self.close();
        let id = uuid::Uuid::new_v4();
        self.panel = Some((id, project));
        id
    }

    pub fn is_open(&self, panel: uuid::Uuid, project: &str) -> bool {
        self.panel
            .as_ref()
            .is_some_and(|(id, owner)| *id == panel && owner == project)
    }

    pub fn start(&mut self, id: String, task: tokio::task::AbortHandle) {
        if let Some((_, old)) = self.request.take() {
            old.abort();
        }
        self.request = Some((id, task));
        self.stage = Some(wisp_dto::WorkflowConversionStage::Preparing);
    }

    pub fn is_running(&self) -> bool {
        self.request.is_some()
    }

    fn accepts(&self, project: &str, id: &str) -> bool {
        self.panel
            .as_ref()
            .is_some_and(|(_, owner)| owner == project)
            && self
                .request
                .as_ref()
                .is_some_and(|(active, _)| active == id)
    }

    pub fn progress(&mut self, project: &str, event: wisp_dto::WorkflowConversionProgress) -> bool {
        if !self.accepts(project, &event.conversion_id) {
            return false;
        }
        self.stage = Some(event.stage);
        true
    }

    pub fn finish(&mut self, project: &str, id: &str) -> bool {
        if !self.accepts(project, id) {
            return false;
        }
        self.request = None;
        self.stage = None;
        true
    }

    pub fn close(&mut self) {
        if let Some((_, task)) = self.request.take() {
            task.abort();
        }
        self.panel = None;
        self.stage = None;
    }
}

impl Drop for SkillConversion {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn conversion_stage(stage: Option<wisp_dto::WorkflowConversionStage>) -> &'static str {
    use wisp_dto::WorkflowConversionStage as Stage;
    match stage {
        None | Some(Stage::Preparing) => tr("Preparing conversion…"),
        Some(Stage::SelectingSources) => tr("Selecting source skills…"),
        Some(Stage::ReadingSources) => tr("Reading method documents…"),
        Some(Stage::Generating) => tr("Writing the workflow…"),
        Some(Stage::Validating) => tr("Checking the workflow…"),
        Some(Stage::Repairing) => tr("Repairing the workflow…"),
        Some(Stage::Saving) => tr("Saving conversion sources…"),
    }
}

pub fn conversion_models(
    settings: Option<&wisp_server::desktop::ModelSettings>,
) -> Vec<(String, String)> {
    settings
        .filter(|settings| {
            settings.source != wisp_server::desktop::ModelSource::Environment
                && settings.magpie.is_none()
        })
        .into_iter()
        .flat_map(|settings| &settings.profiles)
        .filter(|profile| profile.problem.is_none())
        .map(|profile| (profile.id.clone(), profile.name.clone()))
        .collect()
}

/// Keep a method search bound to the same preparing task after list edits.
/// Removing that task clears the choice instead of selecting its neighbour.
pub fn remapped_input(input: Option<usize>, order: &[usize]) -> Option<usize> {
    input.and_then(|old| order.iter().position(|index| *index == old))
}

pub fn method_search_fields(
    input_task: Option<usize>,
    fields: [&str; 4],
) -> Result<wisp_dto::WorkflowMethodSearch, &'static str> {
    let input_task =
        input_task.ok_or_else(|| tr("Choose the task that prepares the method search."))?;
    let error = tr("Method search budgets must be positive whole numbers.");
    let values: Vec<u64> = fields
        .into_iter()
        .map(|text| {
            text.trim()
                .parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or(error)
        })
        .collect::<Result<_, _>>()?;
    Ok(wisp_dto::WorkflowMethodSearch {
        input_task,
        max_candidates: values[0].try_into().map_err(|_| error)?,
        max_wall_seconds: values[1],
        max_evaluator_seconds: values[2],
        max_cost_microunits: values[3],
    })
}

/// How big a workflow is: its tasks, its stages, and how many tasks of
/// one stage do not depend on each other when that is more than one.
pub fn shape_line(workflow: &Workflow) -> String {
    let (stages, widest) = workflow.shape();
    let line = fill(
        tr("{} tasks · {} stages"),
        &[&workflow.tasks.len(), &stages],
    );
    if widest > 1 {
        format!("{line}{}", fill(tr(" · up to {} independent"), &[&widest]))
    } else {
        line
    }
}

/// The library and pickers show the description, falling back to older templates' goals.
pub fn summary_line(description: &str, goal: &str) -> String {
    crate::present::one_line(if description.trim().is_empty() {
        goal
    } else {
        description
    })
}

/// What a capability lets a task's agent do, in a few words.
pub fn capability_label(name: &str) -> &'static str {
    match name {
        "reasoning" => tr("Think only"),
        "project_read" => tr("Read the project"),
        "project_write" => tr("Change the project"),
        "code_run" => tr("Run code"),
        "review" => tr("Review work"),
        "image_inspection" => tr("Inspect images"),
        "visualization" => tr("Create figures"),
        "delegation" => tr("Delegate further"),
        "literature_search" => tr("Search literature"),
        "external_research" => tr("Use research connectors"),
        _ => tr("Other"),
    }
}

/// What a task run as an agent may do; one given nothing reads the
/// project.
pub fn capability_line(capabilities: &[String]) -> String {
    if capabilities.is_empty() {
        return capability_label("project_read").to_owned();
    }
    capabilities
        .iter()
        .map(|name| capability_label(name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `capabilities` with `capability` added, or taken out when it was
/// there, kept in the order the form lists them.
pub fn toggled_capability(capabilities: &[String], capability: &str) -> Vec<String> {
    let had = capabilities.iter().any(|kept| kept == capability);
    wisp_server::desktop::WORKFLOW_CAPABILITIES
        .iter()
        .filter(|name| {
            let kept = capabilities.iter().any(|kept| kept == *name);
            if **name == capability { !had } else { kept }
        })
        .map(|name| name.to_string())
        .collect()
}

/// Typed task limits: empty follows delegation defaults, zero means no limit.
/// Costs use the same integer microunits as the shared executor and WebView.
pub fn agent_fields(
    tokens: &str,
    tool_calls: &str,
    cost: &str,
    seconds: &str,
    shape: &str,
) -> Result<WorkflowAgentSettings, &'static str> {
    fn integer<T: std::str::FromStr>(
        text: &str,
        error: &'static str,
    ) -> Result<Option<T>, &'static str> {
        match text.trim() {
            "" => Ok(None),
            text => text.parse().map(Some).map_err(|_| error),
        }
    }
    let max_tokens = integer(tokens, tr("A token budget is a whole number (0 for none)."))?;
    let max_tool_calls = integer(
        tool_calls,
        tr("A tool-call budget is a whole number (0 for none)."),
    )?;
    let max_cost_microunits = integer(
        cost,
        tr("A cost budget is a whole number of microunits (0 for none)."),
    )?;
    let timeout_secs = integer(seconds, tr("A time limit is a whole number of seconds."))?;
    let shape = match shape.trim() {
        "" => None,
        text => Some(
            serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .filter(serde_json::Value::is_object)
                .ok_or(tr(
                    "A result shape is a JSON object, such as a JSON Schema.",
                ))?,
        ),
    };
    Ok(WorkflowAgentSettings {
        max_tokens,
        max_tool_calls,
        max_cost_microunits,
        timeout_secs,
        output_schema: shape,
        ..Default::default()
    })
}

/// The model a task's agent works on, in words: the delegation default,
/// the sub-agent model, or the conversation's own.
pub fn model_label(model: Option<wisp_server::desktop::ModelTier>) -> &'static str {
    use wisp_server::desktop::ModelTier;
    match model {
        None => tr("Default model"),
        Some(ModelTier::Fast) => tr("Sub-agent model"),
        Some(ModelTier::Inherit) => tr("The conversation's model"),
    }
}

/// How a run as agents is approved, in words.
pub fn approval_label(approval: WorkflowApproval) -> &'static str {
    match approval {
        WorkflowApproval::ReviewAll => tr("Ask before every run"),
        WorkflowApproval::AutoSafe => tr("Start at once when it only reads"),
    }
}

/// Where one task sits on the workflow's map: its stage is its column,
/// and its row is its place among the tasks of that stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapNode {
    pub task: usize,
    pub column: usize,
    pub row: usize,
}

/// The workflow as a map, as the WebView's graph editor lays it out: each
/// task in the column of its stage (one after the latest stage of the
/// tasks it needs), and an edge from each needed task to the task that
/// needs it.
pub fn map(after: &[Vec<usize>]) -> (Vec<MapNode>, Vec<(usize, usize)>) {
    let mut stages: Vec<usize> = Vec::with_capacity(after.len());
    for needs in after {
        let stage = needs
            .iter()
            .filter_map(|needed| stages.get(*needed))
            .max()
            .map_or(0, |latest| latest + 1);
        stages.push(stage);
    }
    let mut filled: Vec<usize> = Vec::new();
    let nodes = stages
        .iter()
        .enumerate()
        .map(|(task, &column)| {
            if filled.len() <= column {
                filled.resize(column + 1, 0);
            }
            let row = filled[column];
            filled[column] += 1;
            MapNode { task, column, row }
        })
        .collect();
    let edges = after
        .iter()
        .enumerate()
        .flat_map(|(task, needs)| needs.iter().map(move |needed| (*needed, task)))
        .filter(|(needed, task)| needed < task)
        .collect();
    (nodes, edges)
}

/// A click on the map's task `clicked` with `picked` picked before: the
/// pick it leaves, and the dependency to add or take away, as the earlier
/// task and the later one that needs it. The first click picks; a click on
/// the picked task lets it go; a click on another joins the two, the one
/// listed later needing the other.
pub fn map_click(picked: Option<usize>, clicked: usize) -> (Option<usize>, Option<(usize, usize)>) {
    match picked {
        None => (Some(clicked), None),
        Some(picked) if picked == clicked => (None, None),
        Some(picked) => (None, Some((picked.min(clicked), picked.max(clicked)))),
    }
}

/// Why dropping one task on another on the map joined nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropRefused {
    /// The task dragged already needs the one it was dropped on, directly
    /// or through others: joining them would make a circle.
    Circle,
}

/// The tasks once task `from` is dragged onto task `to` on the map, as the
/// WebView's graph editor joins two tasks dragged from one to the other:
/// `to` comes to need `from`. A task here only needs tasks listed before
/// it, so when `to` is listed first it moves after `from`, with whatever
/// needs it; the others keep their order. The answer is the new order
/// (each place holds the task's place before) and every task's needs in
/// it. Nothing changes (`Ok(None)`) when `to` needs `from` already, a task
/// is dropped on itself, or either is not in the list; a drop that would
/// make a circle is refused, as the WebView refuses it.
#[allow(clippy::type_complexity)]
pub fn dropped(
    after: &[Vec<usize>],
    from: usize,
    to: usize,
) -> Result<Option<(Vec<usize>, Vec<Vec<usize>>)>, DropRefused> {
    let count = after.len();
    if from == to || from >= count || to >= count || after[to].contains(&from) {
        return Ok(None);
    }
    if needs_through(after, from, to) {
        return Err(DropRefused::Circle);
    }
    let mut needs = after.to_vec();
    needs[to].push(from);
    // Earliest listed first, each once all it needs is placed.
    let mut order = Vec::with_capacity(count);
    let mut placed = vec![false; count];
    while order.len() < count {
        let next = (0..count).find(|&task| {
            !placed[task]
                && needs[task]
                    .iter()
                    .all(|&needed| needed >= count || placed[needed])
        });
        let Some(task) = next else {
            return Err(DropRefused::Circle);
        };
        placed[task] = true;
        order.push(task);
    }
    let mut place = vec![0; count];
    for (new, &old) in order.iter().enumerate() {
        place[old] = new;
    }
    let after = order
        .iter()
        .map(|&old| {
            let mut moved: Vec<usize> = needs[old]
                .iter()
                .filter(|&&needed| needed < count)
                .map(|&needed| place[needed])
                .collect();
            moved.sort_unstable();
            moved.dedup();
            moved
        })
        .collect();
    Ok(Some((order, after)))
}

/// Whether task `task` needs task `needed`, directly or through others.
fn needs_through(after: &[Vec<usize>], task: usize, needed: usize) -> bool {
    let mut seen = vec![false; after.len()];
    let mut open = vec![task];
    while let Some(next) = open.pop() {
        for &earlier in after.get(next).map_or(&[][..], Vec::as_slice) {
            if earlier == needed {
                return true;
            }
            if earlier < seen.len() && !seen[earlier] {
                seen[earlier] = true;
                open.push(earlier);
            }
        }
    }
    false
}

/// The dependencies of every task once the task at `removed` is taken
/// out: nobody needs it any more, and later tasks move up one place.
pub fn without(after: &[Vec<usize>], removed: usize) -> Vec<Vec<usize>> {
    after
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != removed)
        .map(|(_, needs)| {
            needs
                .iter()
                .filter(|needed| **needed != removed)
                .map(|needed| {
                    if *needed > removed {
                        needed - 1
                    } else {
                        *needed
                    }
                })
                .collect()
        })
        .collect()
}

/// `needs` with `task` added, or taken out when it was there; sorted.
pub fn toggled(needs: &[usize], task: usize) -> Vec<usize> {
    let mut next: Vec<usize> = needs
        .iter()
        .copied()
        .filter(|needed| *needed != task)
        .collect();
    if next.len() == needs.len() {
        next.push(task);
    }
    next.sort_unstable();
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_server::desktop::WorkflowTask;

    #[test]
    fn builtin_workflow_editor_copies_without_changing_nodes_or_bindings() {
        let original = Workflow {
            id: "develop_computational_method".into(),
            name: "Method".into(),
            description: "Details".into(),
            goal: "Goal".into(),
            tasks: vec![WorkflowTask {
                id: "prepare_contract".into(),
                title: "Contract".into(),
                instructions: "Prepare".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let copied = editable_copy(&original);
        assert!(copied.id.is_empty());
        assert_ne!(copied.name, original.name);
        assert_eq!(copied.tasks, original.tasks);
        assert_eq!(copied.description, original.description);
        assert_eq!(copied.approval, original.approval);
        assert_eq!(editable_copy(&copied), copied);
        assert_eq!(original.id, "develop_computational_method");
    }

    #[test]
    fn conversion_model_choices_only_offer_usable_saved_profiles_without_overrides() {
        use wisp_server::desktop::{ModelFields, ModelProfile, ModelSettings, ModelSource};
        let profile = |id: &str, problem: Option<String>| ModelProfile {
            id: id.into(),
            name: format!("Name {id}"),
            fields: ModelFields::default(),
            has_api_key: true,
            is_default: false,
            problem,
            sees: false,
        };
        let mut settings = ModelSettings {
            profiles: vec![
                profile("good", None),
                profile("broken", Some("missing key".into())),
            ],
            source: ModelSource::Saved,
            magpie: None,
        };
        assert_eq!(
            conversion_models(Some(&settings)),
            [("good".into(), "Name good".into())]
        );
        settings.magpie = Some("magpie-model".into());
        assert!(conversion_models(Some(&settings)).is_empty());
        settings.magpie = None;
        settings.source = ModelSource::Environment;
        assert!(conversion_models(Some(&settings)).is_empty());
        assert!(conversion_models(None).is_empty());
    }

    #[test]
    fn skill_conversion_cancels_on_escape_and_rejects_reopened_or_foreign_results() {
        use crate::layers::{EscapeStack, Layer};
        use wisp_dto::{WorkflowConversionProgress, WorkflowConversionStage as Stage};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut state = SkillConversion::default();
            let old_panel = state.open("p".into());
            let old = tokio::spawn(std::future::pending::<()>());
            state.start("old".into(), old.abort_handle());
            let event = |id: &str| WorkflowConversionProgress {
                conversion_id: id.into(),
                stage: Stage::Generating,
            };
            assert!(state.progress("p", event("old")));
            assert!(!state.progress("other", event("old")));
            assert!(!state.finish("other", "old"));
            // Escape immediately after opening leaves the parent page open.
            let mut stack = EscapeStack::default();
            stack.open(Layer::Settings);
            stack.open(Layer::WorkflowFromSkills);
            assert_eq!(stack.dismiss_top(), Some(Layer::WorkflowFromSkills));
            state.close();
            assert!(stack.contains(Layer::Settings));
            assert!(old.await.unwrap_err().is_cancelled());
            assert!(!state.is_running());
            assert_eq!(state.stage, None);
            let new_panel = state.open("p".into());
            assert!(!state.is_open(old_panel, "p"));
            assert!(state.is_open(new_panel, "p"));
            let current = tokio::spawn(async {});
            state.start("current".into(), current.abort_handle());
            current.await.unwrap();
            assert!(!state.progress("p", event("old")));
            assert!(!state.finish("p", "old"));
            assert!(state.is_running());
            assert!(state.finish("p", "current"));
            assert!(!state.progress("p", event("current")));
            let changing = tokio::spawn(std::future::pending::<()>());
            state.start("changing".into(), changing.abort_handle());
            state.open("other".into());
            assert!(changing.await.unwrap_err().is_cancelled());
            assert!(!state.finish("p", "changing"));
            let closing = tokio::spawn(std::future::pending::<()>());
            state.start("closing-window".into(), closing.abort_handle());
            drop(state);
            assert!(closing.await.unwrap_err().is_cancelled());
        });
    }

    #[test]
    fn skill_conversion_names_each_host_stage() {
        use wisp_dto::WorkflowConversionStage as Stage;
        for (stage, text) in [
            (Stage::Preparing, "Preparing conversion…"),
            (Stage::SelectingSources, "Selecting source skills…"),
            (Stage::ReadingSources, "Reading method documents…"),
            (Stage::Generating, "Writing the workflow…"),
            (Stage::Validating, "Checking the workflow…"),
            (Stage::Repairing, "Repairing the workflow…"),
            (Stage::Saving, "Saving conversion sources…"),
        ] {
            assert_eq!(conversion_stage(Some(stage)), text);
        }
    }

    #[test]
    fn method_search_inputs_follow_reordered_tasks_and_clear_when_removed() {
        let after = vec![vec![], vec![], vec![0]];
        let (order, needs) = dropped(&after, 1, 0).unwrap().unwrap();
        assert_eq!(order, [1, 0, 2]);
        let input = remapped_input(Some(0), &order);
        assert_eq!(input, Some(1));
        assert!(needs[2].contains(&input.unwrap()));
        assert_eq!(remapped_input(Some(0), &[1, 2]), None);
        assert_eq!(remapped_input(Some(2), &[0, 2]), Some(1));
        assert_eq!(remapped_input(None, &[0, 1]), None);
        let removed_edge = toggled(&needs[2], 1);
        assert_eq!(input.filter(|id| removed_edge.contains(id)), None);
    }

    #[test]
    fn method_search_fields_require_an_input_and_positive_integer_budgets() {
        let fields = ["3", "600", "30", "18446744073709551615"];
        let activity = method_search_fields(Some(2), fields).unwrap();
        assert_eq!(activity.input_task, 2);
        assert_eq!(activity.max_cost_microunits, u64::MAX);
        assert!(method_search_fields(None, fields).is_err());
        for index in 0..4 {
            for invalid in ["", "0", "-1", "2.5", "18446744073709551616"] {
                let mut bad = fields;
                bad[index] = invalid;
                assert!(method_search_fields(Some(0), bad).is_err());
            }
        }
        assert!(method_search_fields(Some(0), ["4294967296", "600", "30", "100"]).is_err());
    }

    fn task(after: &[usize]) -> WorkflowTask {
        WorkflowTask {
            id: String::new(),
            title: "t".into(),
            method_search: None,
            instructions: "i".into(),
            after: after.to_vec(),
            capabilities: Vec::new(),
            agent: Default::default(),
        }
    }

    #[test]
    fn a_task_says_what_its_agent_may_do() {
        assert_eq!(capability_line(&[]), "Read the project");
        assert_eq!(
            capability_line(&["project_read".into(), "code_run".into()]),
            "Read the project, Run code"
        );
        // Every capability a template can grant has words of its own.
        for name in wisp_server::desktop::WORKFLOW_CAPABILITIES {
            assert_ne!(capability_label(name), "Other", "{name}");
        }
        assert_eq!(
            approval_label(WorkflowApproval::default()),
            "Ask before every run"
        );
        let on = toggled_capability(&["code_run".into()], "project_read");
        assert_eq!(on, ["project_read", "code_run"]);
        assert_eq!(toggled_capability(&on, "code_run"), ["project_read"]);
        let extended = vec![
            "image_inspection".into(),
            "visualization".into(),
            "delegation".into(),
            "literature_search".into(),
            "external_research".into(),
        ];
        assert_eq!(
            capability_line(&extended),
            "Inspect images, Create figures, Delegate further, Search literature, Use research connectors"
        );
        // Editing an unrelated permission keeps all the imported choices.
        let mut expected = vec!["project_read".into()];
        expected.extend(extended.clone());
        assert_eq!(toggled_capability(&extended, "project_read"), expected);
        for removed in &extended {
            assert_eq!(
                toggled_capability(&extended, removed),
                extended
                    .iter()
                    .filter(|name| *name != removed)
                    .cloned()
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn the_map_puts_tasks_in_stage_columns_and_clicks_join_them() {
        // 0; 1 after 0; 2 alone; 3 after 1 and 2.
        let after = vec![vec![], vec![0], vec![], vec![1, 2]];
        let (nodes, edges) = map(&after);
        let at: Vec<(usize, usize)> = nodes.iter().map(|node| (node.column, node.row)).collect();
        assert_eq!(at, [(0, 0), (1, 0), (0, 1), (2, 0)]);
        assert_eq!(edges, [(0, 1), (1, 3), (2, 3)]);
        assert_eq!(map(&[]), (vec![], vec![]));

        // Pick, let go, and join either way round: the later task needs
        // the earlier one.
        assert_eq!(map_click(None, 2), (Some(2), None));
        assert_eq!(map_click(Some(2), 2), (None, None));
        assert_eq!(map_click(Some(3), 1), (None, Some((1, 3))));
        assert_eq!(map_click(Some(0), 2), (None, Some((0, 2))));
    }

    #[test]
    fn a_tasks_agent_settings_are_read_from_their_fields() {
        assert_eq!(agent_fields(" ", "", "", "", ""), Ok(Default::default()));
        let typed =
            agent_fields("9000", "20", " 500000 ", " 600 ", r#"{"type": "object"}"#).unwrap();
        assert_eq!(
            (typed.max_tokens, typed.timeout_secs),
            (Some(9000), Some(600))
        );
        assert_eq!(
            (typed.max_tool_calls, typed.max_cost_microunits),
            (Some(20), Some(500_000))
        );
        assert_eq!(typed.output_schema.unwrap()["type"], "object");
        let zero = agent_fields("0", "0", "0", "0", "").unwrap();
        assert_eq!(
            (
                zero.max_tokens,
                zero.max_tool_calls,
                zero.max_cost_microunits,
                zero.timeout_secs
            ),
            (Some(0), Some(0), Some(0), Some(0))
        );
        for bad in ["-1", "1.5", "many", "18446744073709551616"] {
            assert!(agent_fields(bad, "", "", "", "").is_err());
            assert!(agent_fields("", bad, "", "", "").is_err());
            assert!(agent_fields("", "", bad, "", "").is_err());
        }
        assert!(agent_fields("", "4294967296", "", "", "").is_err());
        assert_eq!(
            agent_fields("", "", "18446744073709551615", "", "")
                .unwrap()
                .max_cost_microunits,
            Some(u64::MAX)
        );
        assert!(agent_fields("", "", "", "-1", "").is_err());
        assert!(agent_fields("", "", "", "", "[1]").is_err());
        assert!(agent_fields("", "", "", "", "{not json").is_err());
        assert_eq!(model_label(None), "Default model");
    }

    #[test]
    fn workflow_description_is_shown_in_library_and_pickers_with_a_goal_fallback() {
        assert_eq!(
            summary_line("  筛选流程\nFor the lab.  ", "Execution goal"),
            "筛选流程 For the lab."
        );
        assert_eq!(
            summary_line(" \n ", "Older\nexecution goal"),
            "Older execution goal"
        );
        assert_eq!(summary_line("", ""), "");
    }

    #[test]
    fn a_workflow_says_how_many_tasks_and_stages_it_has() {
        let mut workflow = Workflow {
            id: "w".into(),
            name: "Screen".into(),
            goal: "Find hits".into(),
            description: String::new(),
            tasks: vec![task(&[]), task(&[0]), task(&[1])],
            approval: WorkflowApproval::ReviewAll,
            context: String::new(),
            conversion: None,
        };
        assert_eq!(shape_line(&workflow), "3 tasks · 3 stages");
        workflow.tasks[2].after = vec![0];
        assert_eq!(
            shape_line(&workflow),
            "3 tasks · 2 stages · up to 2 independent"
        );
    }

    #[test]
    fn dropping_a_task_on_another_makes_that_one_need_it() {
        // 0; 1 after 0; 2 alone; 3 after 1.
        let after = vec![vec![], vec![0], vec![], vec![1]];
        // Onto a later task: it needs the dragged one, nothing moves.
        assert_eq!(
            dropped(&after, 2, 3),
            Ok(Some((
                vec![0, 1, 2, 3],
                vec![vec![], vec![0], vec![], vec![1, 2]]
            )))
        );
        // Onto an earlier task: it moves after the dragged one, and so does
        // what needs it; the rest keep their order and their needs.
        assert_eq!(
            dropped(&after, 2, 1),
            Ok(Some((
                vec![0, 2, 1, 3],
                vec![vec![], vec![], vec![0, 1], vec![2]]
            )))
        );
        // Onto a task listed first, from the last one alone.
        let lone = vec![vec![], vec![], vec![]];
        assert_eq!(
            dropped(&lone, 2, 0),
            Ok(Some((vec![1, 2, 0], vec![vec![], vec![], vec![1]])))
        );
        // Already needed, on itself, or not in the list: nothing changes.
        assert_eq!(dropped(&after, 0, 1), Ok(None));
        assert_eq!(dropped(&after, 2, 2), Ok(None));
        assert_eq!(dropped(&after, 9, 1), Ok(None));
        assert_eq!(dropped(&after, 1, 9), Ok(None));
        // A circle is refused, whether direct or through another task.
        assert_eq!(dropped(&after, 1, 0), Err(DropRefused::Circle));
        assert_eq!(dropped(&after, 3, 0), Err(DropRefused::Circle));
        // What the map shows afterwards: the earlier task, now after the
        // dragged one, is in a later stage.
        let (_, moved) = dropped(&after, 2, 1).unwrap().unwrap();
        let (nodes, edges) = map(&moved);
        let stages: Vec<usize> = nodes.iter().map(|node| node.column).collect();
        assert_eq!(stages, [0, 0, 1, 2]);
        assert_eq!(edges, [(0, 2), (1, 2), (2, 3)]);
    }

    #[test]
    fn removing_a_task_keeps_the_other_dependencies_pointing_at_the_same_tasks() {
        // 0, 1 after 0, 2 after 0 and 1, 3 after 2.
        let after = vec![vec![], vec![0], vec![0, 1], vec![2]];
        assert_eq!(without(&after, 1), [vec![], vec![0], vec![1]]);
        assert_eq!(without(&after, 0), [vec![], vec![0], vec![1]]);
        assert_eq!(without(&after, 3), [vec![], vec![0], vec![0, 1]]);
        assert_eq!(toggled(&[0, 2], 1), [0, 1, 2]);
        assert_eq!(toggled(&[0, 1, 2], 1), [0, 2]);
        assert_eq!(toggled(&[], 0), [0]);
    }
}
